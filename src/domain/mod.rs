use std::collections::HashMap;

pub mod template;

// Domain model for bookmark commands
// Uses enum instead of trait for better performance (no heap allocation, no vtable dispatch)

#[derive(Debug, Clone)]
pub enum Command {
    Variable {
        base_url: String,
        template: template::Template, // Parsed AST
        description: String,
        metadata: Option<template::TemplateMetadata>,
    },
    Nested {
        /// The parent bookmark's own URL — where a bare alias (no
        /// subcommand) lands. This used to be discarded when loading
        /// from the database, which is why bare nested aliases
        /// resolved to an empty redirect and failed.
        base_url: String,
        children: HashMap<String, Command>,
        description: String,
    },
}

impl Command {
    pub fn description(&self) -> &str {
        match self {
            Command::Variable { description, .. } => description,
            Command::Nested { description, .. } => description,
        }
    }

    pub fn base_url(&self) -> &str {
        match self {
            Command::Variable { base_url, .. } => base_url,
            Command::Nested { base_url, .. } => base_url,
        }
    }

    pub fn get_redirect_url(&self, query: &str) -> String {
        match self {
            Command::Variable {
                base_url, template, ..
            } => {
                // For variable templates, map query to variables
                if query.trim().is_empty() {
                    return base_url.clone();
                }

                let mut vars = HashMap::new();
                let template_vars = template.variables();

                // Add {url} as built-in variable mapped to base_url
                vars.insert("url".to_string(), base_url.clone());

                // Check if template has a "query" variable
                let has_query_var = template_vars.iter().any(|v| v.name == "query");

                // Filter out built-in variables like {url} for user variables
                let user_vars: Vec<_> = template_vars.iter().filter(|v| v.name != "url").collect();

                if has_query_var && user_vars.len() == 1 && user_vars[0].name == "query" {
                    // Only user variable is {query} - map entire query to it
                    vars.insert("query".to_string(), query.to_string());
                } else if template_vars.is_empty() {
                    // No variables in template, just return base URL
                    return base_url.clone();
                } else {
                    // Multiple variables - split query by whitespace and map positionally
                    let query_parts: Vec<&str> = query.split_whitespace().collect();

                    for (i, var) in user_vars.iter().enumerate() {
                        if i < query_parts.len() {
                            vars.insert(var.name.clone(), query_parts[i].to_string());
                        }
                        // If not enough args provided, variables will use defaults or be empty
                    }

                    // If there are extra args beyond the variables, join them as "query" if it exists
                    if query_parts.len() > user_vars.len() && has_query_var {
                        let remaining = query_parts[user_vars.len()..].join(" ");
                        vars.insert("query".to_string(), remaining);
                    }
                }

                // Use resolver to expand template
                let resolver = template::TemplateResolver::new();
                resolver
                    .resolve(template, &vars)
                    .unwrap_or_else(|_| base_url.clone())
            }
            Command::Nested {
                base_url, children, ..
            } => {
                // A bare nested alias (no subcommand) goes to the
                // parent's own URL — previously this fell into the
                // else branch and produced an empty redirect target,
                // which broke the navigation entirely. An unknown
                // subcommand lands on the parent's URL too rather
                // than failing with an empty Location.
                let query = query.trim();
                if query.is_empty() {
                    return base_url.clone();
                }
                let parts: Vec<&str> = query.splitn(2, ' ').collect();
                // Subcommand aliases fold like root aliases; the rest
                // of the query is passed to the child untouched.
                if let Some(child) = children.get(&crate::validation::normalize_alias(parts[0])) {
                    child.get_redirect_url(parts.get(1).unwrap_or(&""))
                } else {
                    base_url.clone()
                }
            }
        }
    }
}
