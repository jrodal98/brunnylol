// Database module for user management and bookmarks

pub mod ai;
pub mod bookmarks;
pub mod seed;
pub mod tokens;

use anyhow::{Context, Result};
use sqlx::{sqlite::SqlitePool, Row};
use std::collections::HashMap;

// Initialize database and run migrations
pub async fn init_db(db_path: &str) -> Result<SqlitePool> {
    let database_url = format!("sqlite:{}", db_path);

    // Create the database file if it doesn't exist (skip for in-memory databases)
    if db_path != ":memory:" && !std::path::Path::new(db_path).exists() {
        std::fs::File::create(db_path)?;
    }

    // Connect to the database
    let pool = SqlitePool::connect(&database_url)
        .await
        .context("Failed to connect to database")?;

    // Enable foreign keys
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .context("Failed to enable foreign keys")?;

    // Run consolidated migrations (all idempotent, safe on every startup)
    let migration_sql = include_str!("../../migrations/001_initial_schema.sql");
    sqlx::query(migration_sql)
        .execute(&pool)
        .await
        .context("Failed to run migrations")?;

    let ai_migration_sql = include_str!("../../migrations/002_ai_settings.sql");
    sqlx::query(ai_migration_sql)
        .execute(&pool)
        .await
        .context("Failed to run AI migrations")?;

    let features_migration_sql = include_str!("../../migrations/003_features.sql");
    sqlx::query(features_migration_sql)
        .execute(&pool)
        .await
        .context("Failed to run feature migrations")?;

    let lowercase_aliases_sql = include_str!("../../migrations/004_lowercase_aliases.sql");
    sqlx::query(lowercase_aliases_sql)
        .execute(&pool)
        .await
        .context("Failed to run lowercase-alias migration")?;

    Ok(pool)
}

// User models
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub is_admin: bool,
    pub default_alias: Option<String>,
}

/// Registration is open only while no users exist yet (the first account
/// created becomes the admin; after that, admins create accounts).
/// Used to decide whether Register links should be shown at all.
pub async fn registration_open(pool: &SqlitePool) -> bool {
    let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
        .fetch_one(pool)
        .await;
    matches!(count, Ok(0))
}

// Create a new user (first user becomes admin automatically)
pub async fn create_user(pool: &SqlitePool, username: &str, password_hash: &str) -> Result<User> {
    // Check if this is the first user
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(pool)
        .await?;

    let is_admin = count == 0;

    // Insert user
    let result =
        sqlx::query("INSERT INTO users (username, password_hash, is_admin) VALUES (?, ?, ?)")
            .bind(username)
            .bind(password_hash)
            .bind(is_admin)
            .execute(pool)
            .await?;

    Ok(User {
        id: result.last_insert_rowid(),
        username: username.to_string(),
        is_admin,
        default_alias: None,
    })
}

// Find user by username
pub async fn get_user_by_username(
    pool: &SqlitePool,
    username: &str,
) -> Result<Option<(i64, String, bool)>> {
    let result = sqlx::query(
        "SELECT id, password_hash, is_admin FROM users WHERE username = ? COLLATE NOCASE",
    )
    .bind(username)
    .fetch_optional(pool)
    .await?;

    Ok(result.map(|row| {
        (
            row.get::<i64, _>("id"),
            row.get::<String, _>("password_hash"),
            row.get::<bool, _>("is_admin"),
        )
    }))
}

// Get user by ID
pub async fn get_user_by_id(pool: &SqlitePool, user_id: i64) -> Result<Option<User>> {
    let user = sqlx::query_as::<_, User>(
        "SELECT id, username, is_admin, default_alias FROM users WHERE id = ?",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    Ok(user)
}

// Count admin users (used to protect the last remaining admin)
pub async fn count_admins(pool: &SqlitePool) -> Result<i64> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE is_admin = TRUE")
        .fetch_one(pool)
        .await?;
    Ok(count)
}

// Promote or demote a user (admin user management)
pub async fn set_user_admin(pool: &SqlitePool, user_id: i64, is_admin: bool) -> Result<()> {
    sqlx::query("UPDATE users SET is_admin = ? WHERE id = ?")
        .bind(is_admin)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

// Delete a user. Their sessions, personal bookmarks (and nested
// bookmarks under them), overrides, and AI settings are removed by
// ON DELETE CASCADE foreign keys.
pub async fn delete_user(pool: &SqlitePool, user_id: i64) -> Result<()> {
    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

// List all users (admin only)
pub async fn list_all_users(pool: &SqlitePool) -> Result<Vec<User>> {
    let users = sqlx::query_as::<_, User>(
        "SELECT id, username, is_admin, default_alias FROM users ORDER BY created_at DESC",
    )
    .fetch_all(pool)
    .await?;

    Ok(users)
}

// Get bookmark counts for all users (optimized, avoids N+1)
pub async fn get_user_bookmark_counts(pool: &SqlitePool) -> Result<HashMap<i64, usize>> {
    let rows = sqlx::query(
        "SELECT user_id, COUNT(*) as count
         FROM bookmarks
         WHERE scope = 'personal' AND user_id IS NOT NULL
         GROUP BY user_id",
    )
    .fetch_all(pool)
    .await?;

    let mut counts = HashMap::new();
    for row in rows {
        let user_id: i64 = row.get("user_id");
        let count: i64 = row.get("count");
        counts.insert(user_id, count as usize);
    }

    Ok(counts)
}

// Session management
pub async fn create_session(pool: &SqlitePool, user_id: i64) -> Result<String> {
    let session_id = uuid::Uuid::new_v4().to_string();
    // Set expiration to 10 years (essentially permanent until logout/password change)
    let expires_at = chrono::Utc::now() + chrono::Duration::days(3650);

    sqlx::query("INSERT INTO sessions (id, user_id, expires_at) VALUES (?, ?, ?)")
        .bind(&session_id)
        .bind(user_id)
        .bind(expires_at.to_rfc3339())
        .execute(pool)
        .await?;

    Ok(session_id)
}

// Validate session and return user_id
pub async fn validate_session(pool: &SqlitePool, session_id: &str) -> Result<Option<i64>> {
    let result =
        sqlx::query("SELECT user_id FROM sessions WHERE id = ? AND expires_at > datetime('now')")
            .bind(session_id)
            .fetch_optional(pool)
            .await?;

    Ok(result.map(|row| row.get("user_id")))
}

// Delete session (logout)
pub async fn delete_session(pool: &SqlitePool, session_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(session_id)
        .execute(pool)
        .await?;

    Ok(())
}

// Delete all sessions for a user (for password changes)
pub async fn delete_all_user_sessions(pool: &SqlitePool, user_id: i64) -> Result<()> {
    sqlx::query("DELETE FROM sessions WHERE user_id = ?")
        .bind(user_id)
        .execute(pool)
        .await?;

    Ok(())
}

// Cleanup expired sessions
pub async fn cleanup_expired_sessions(pool: &SqlitePool) -> Result<u64> {
    let result = sqlx::query("DELETE FROM sessions WHERE expires_at < datetime('now')")
        .execute(pool)
        .await?;

    Ok(result.rows_affected())
}

// Bookmark models

// Unified bookmark scope - represents whether a bookmark is personal or global
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BookmarkScope {
    Personal { user_id: i64 },
    Global,
}

impl BookmarkScope {
    pub fn to_db_string(&self) -> &'static str {
        match self {
            BookmarkScope::Personal { .. } => "personal",
            BookmarkScope::Global => "global",
        }
    }

    pub fn user_id(&self) -> Option<i64> {
        match self {
            BookmarkScope::Personal { user_id } => Some(*user_id),
            BookmarkScope::Global => None,
        }
    }
}

// Unified bookmark struct (replaces UserBookmark and GlobalBookmark)
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Bookmark {
    pub id: i64,
    pub scope: String,        // "personal" or "global"
    pub user_id: Option<i64>, // NULL for global bookmarks
    pub alias: String,
    pub bookmark_type: String,
    pub url: String,
    pub description: String,
    pub command_template: Option<String>,
    pub created_by: Option<i64>, // Track who created global bookmarks
    pub variable_metadata: Option<String>, // JSON metadata for template variables
}

impl Bookmark {
    pub fn scope_enum(&self) -> BookmarkScope {
        match self.scope.as_str() {
            "personal" => BookmarkScope::Personal {
                user_id: self.user_id.expect("Personal bookmark must have user_id"),
            },
            "global" => BookmarkScope::Global,
            _ => unreachable!("Invalid scope in database: {}", self.scope),
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct NestedBookmark {
    pub id: i64,
    pub parent_bookmark_id: i64,
    pub alias: String,
    pub url: String,
    pub description: String,
    pub command_template: Option<String>,
    pub display_order: i32,
    pub variable_metadata: Option<String>, // JSON metadata for template variables
}

pub async fn get_nested_bookmark_by_id(
    pool: &SqlitePool,
    nested_id: i64,
) -> Result<Option<NestedBookmark>> {
    let nested = sqlx::query_as::<_, NestedBookmark>(
        "SELECT id, parent_bookmark_id, alias, url, description, command_template, display_order, variable_metadata
         FROM nested_bookmarks
         WHERE id = ?"
    )
    .bind(nested_id)
    .fetch_optional(pool)
    .await?;

    Ok(nested)
}

// Update a bookmark
pub async fn get_user_overrides(
    pool: &SqlitePool,
    user_id: i64,
) -> Result<Vec<(String, bool, Option<String>, Option<String>)>> {
    let rows = sqlx::query(
        "SELECT builtin_alias, is_disabled, custom_alias, additional_aliases
         FROM user_bookmark_overrides
         WHERE user_id = ?",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.get("builtin_alias"),
                row.get("is_disabled"),
                row.get("custom_alias"),
                row.get("additional_aliases"),
            )
        })
        .collect())
}

// Create or update override for built-in bookmark
pub async fn upsert_override(
    pool: &SqlitePool,
    user_id: i64,
    builtin_alias: &str,
    is_disabled: bool,
    custom_alias: Option<&str>,
    additional_aliases: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO user_bookmark_overrides (user_id, builtin_alias, is_disabled, custom_alias, additional_aliases)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(user_id, builtin_alias)
         DO UPDATE SET is_disabled = ?, custom_alias = ?, additional_aliases = ?, updated_at = CURRENT_TIMESTAMP"
    )
    .bind(user_id)
    .bind(crate::validation::normalize_alias(builtin_alias))
    .bind(is_disabled)
    .bind(custom_alias.map(crate::validation::normalize_alias))
    .bind(additional_aliases)
    .bind(is_disabled)
    .bind(custom_alias.map(crate::validation::normalize_alias))
    .bind(additional_aliases)
    .execute(pool)
    .await?;

    Ok(())
}

// Delete override (reset to built-in default)
pub async fn delete_override(pool: &SqlitePool, user_id: i64, builtin_alias: &str) -> Result<()> {
    sqlx::query("DELETE FROM user_bookmark_overrides WHERE user_id = ? AND builtin_alias = ?")
        .bind(user_id)
        .bind(crate::validation::normalize_alias(builtin_alias))
        .execute(pool)
        .await?;

    Ok(())
}

// Get set of disabled global bookmark aliases for a user
pub async fn get_disabled_global_aliases(
    pool: &SqlitePool,
    user_id: i64,
) -> std::collections::HashSet<String> {
    get_user_overrides(pool, user_id)
        .await
        .ok()
        .unwrap_or_default()
        .iter()
        .filter(|(_, is_disabled, _, _)| *is_disabled)
        .map(|(alias, _, _, _)| crate::validation::normalize_alias(alias))
        .collect()
}

// Update user's default alias preference
pub async fn update_user_default_alias(
    pool: &SqlitePool,
    user_id: i64,
    default_alias: Option<&str>,
) -> Result<()> {
    sqlx::query("UPDATE users SET default_alias = ? WHERE id = ?")
        .bind(default_alias.map(crate::validation::normalize_alias))
        .bind(user_id)
        .execute(pool)
        .await?;

    Ok(())
}

// Global bookmark functions

// Check if global bookmarks table is empty
// ============================================================================
// UNIFIED BOOKMARK API
// ============================================================================

/// Fields for creating a bookmark in the unified schema. A params
/// struct (rather than eight positional arguments) keeps call sites
/// self-describing and lets the schema grow without breaking them.
pub struct NewBookmark<'a> {
    pub scope: BookmarkScope,
    pub alias: &'a str,
    pub bookmark_type: &'a str,
    pub url: &'a str,
    pub description: &'a str,
    pub command_template: Option<&'a str>,
    pub created_by: Option<i64>,
}

// Create a bookmark in the unified schema
pub async fn create_bookmark(pool: &SqlitePool, new: NewBookmark<'_>) -> Result<i64> {
    let result = sqlx::query(
        "INSERT INTO bookmarks
         (scope, user_id, alias, bookmark_type, url, description, command_template, created_by)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(new.scope.to_db_string())
    .bind(new.scope.user_id())
    .bind(crate::validation::normalize_alias(new.alias))
    .bind(new.bookmark_type)
    .bind(new.url)
    .bind(new.description)
    .bind(new.command_template)
    .bind(new.created_by)
    .execute(pool)
    .await?;

    Ok(result.last_insert_rowid())
}

// Get all bookmarks for a given scope
pub async fn get_bookmarks(pool: &SqlitePool, scope: BookmarkScope) -> Result<Vec<Bookmark>> {
    let bookmarks = sqlx::query_as::<_, Bookmark>(
        "SELECT id, scope, user_id, alias, bookmark_type, url, description, command_template, created_by, variable_metadata
         FROM bookmarks
         WHERE scope = ? AND (user_id = ? OR user_id IS NULL)
         ORDER BY alias"
    )
    .bind(scope.to_db_string())
    .bind(scope.user_id())
    .fetch_all(pool)
    .await?;

    Ok(bookmarks)
}

// Get a single bookmark by ID
pub async fn get_bookmark_by_id(pool: &SqlitePool, bookmark_id: i64) -> Result<Option<Bookmark>> {
    let bookmark = sqlx::query_as::<_, Bookmark>(
        "SELECT id, scope, user_id, alias, bookmark_type, url, description, command_template, created_by, variable_metadata
         FROM bookmarks
         WHERE id = ?"
    )
    .bind(bookmark_id)
    .fetch_optional(pool)
    .await?;

    Ok(bookmark)
}

// Get global bookmark ID by alias
pub async fn get_global_bookmark_id_by_alias(pool: &SqlitePool, alias: &str) -> Result<i64> {
    let id = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM bookmarks WHERE scope = 'global' AND alias = ?",
    )
    .bind(alias)
    .fetch_one(pool)
    .await?;

    Ok(id)
}

// Update a bookmark
pub async fn update_bookmark(
    pool: &SqlitePool,
    bookmark_id: i64,
    scope: BookmarkScope,
    alias: &str,
    url: &str,
    description: &str,
    command_template: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE bookmarks
         SET alias = ?, url = ?, description = ?, command_template = ?, updated_at = CURRENT_TIMESTAMP
         WHERE id = ? AND scope = ? AND (user_id = ? OR user_id IS NULL)"
    )
    .bind(crate::validation::normalize_alias(alias))
    .bind(url)
    .bind(description)
    .bind(command_template)
    .bind(bookmark_id)
    .bind(scope.to_db_string())
    .bind(scope.user_id())
    .execute(pool)
    .await?;

    Ok(())
}

// Delete a bookmark
pub async fn delete_bookmark(
    pool: &SqlitePool,
    bookmark_id: i64,
    scope: BookmarkScope,
) -> Result<()> {
    sqlx::query(
        "DELETE FROM bookmarks
         WHERE id = ? AND scope = ? AND (user_id = ? OR user_id IS NULL)",
    )
    .bind(bookmark_id)
    .bind(scope.to_db_string())
    .bind(scope.user_id())
    .execute(pool)
    .await?;

    Ok(())
}

// Get nested bookmarks for a parent bookmark (unified - works for both personal and global)
pub async fn get_nested_bookmarks(
    pool: &SqlitePool,
    parent_bookmark_id: i64,
) -> Result<Vec<NestedBookmark>> {
    let nested = sqlx::query_as::<_, NestedBookmark>(
        "SELECT id, parent_bookmark_id, alias, url, description, command_template, display_order, variable_metadata
         FROM nested_bookmarks
         WHERE parent_bookmark_id = ?
         ORDER BY display_order, alias"
    )
    .bind(parent_bookmark_id)
    .fetch_all(pool)
    .await?;

    Ok(nested)
}

// Create nested bookmark (unified)
pub async fn create_nested_bookmark(
    pool: &SqlitePool,
    parent_bookmark_id: i64,
    alias: &str,
    url: &str,
    description: &str,
    command_template: Option<&str>,
    display_order: i32,
) -> Result<i64> {
    let result = sqlx::query(
        "INSERT INTO nested_bookmarks
         (parent_bookmark_id, alias, url, description, command_template, display_order)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(parent_bookmark_id)
    .bind(crate::validation::normalize_alias(alias))
    .bind(url)
    .bind(description)
    .bind(command_template)
    .bind(display_order)
    .execute(pool)
    .await?;

    Ok(result.last_insert_rowid())
}

// Delete nested bookmark (unified)
pub async fn delete_nested_bookmark(pool: &SqlitePool, nested_id: i64) -> Result<()> {
    sqlx::query("DELETE FROM nested_bookmarks WHERE id = ?")
        .bind(nested_id)
        .execute(pool)
        .await?;

    Ok(())
}

// Check if bookmarks table is empty (for a given scope)
pub async fn is_bookmarks_empty(pool: &SqlitePool, scope: BookmarkScope) -> Result<bool> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bookmarks WHERE scope = ?")
        .bind(scope.to_db_string())
        .fetch_one(pool)
        .await?;
    Ok(count == 0)
}

// Get bookmarks with nested bookmarks in a single query (fixes N+1 problem)
pub async fn get_bookmarks_with_nested(
    pool: &SqlitePool,
    scope: BookmarkScope,
) -> Result<Vec<(Bookmark, Vec<NestedBookmark>)>> {
    // Fetch all bookmarks for scope
    let bookmarks = get_bookmarks(pool, scope).await?;

    if bookmarks.is_empty() {
        return Ok(vec![]);
    }

    // Collect bookmark IDs
    let bookmark_ids: Vec<i64> = bookmarks.iter().map(|b| b.id).collect();

    // Fetch ALL nested bookmarks in one query
    let all_nested = if !bookmark_ids.is_empty() {
        // Build query with IN clause
        let placeholders = bookmark_ids
            .iter()
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(",");
        let query_str = format!(
            "SELECT id, parent_bookmark_id, alias, url, description, command_template, display_order, variable_metadata
             FROM nested_bookmarks
             WHERE parent_bookmark_id IN ({})
             ORDER BY parent_bookmark_id, display_order, alias",
            placeholders
        );

        let mut query = sqlx::query_as::<_, NestedBookmark>(&query_str);
        for id in &bookmark_ids {
            query = query.bind(id);
        }

        query.fetch_all(pool).await?
    } else {
        vec![]
    };

    // Group nested bookmarks by parent_id
    let mut nested_map: HashMap<i64, Vec<NestedBookmark>> = HashMap::new();
    for nested in all_nested {
        nested_map
            .entry(nested.parent_bookmark_id)
            .or_default()
            .push(nested);
    }

    // Combine bookmarks with their nested bookmarks
    let result = bookmarks
        .into_iter()
        .map(|bookmark| {
            let nested = nested_map.remove(&bookmark.id).unwrap_or_default();
            (bookmark, nested)
        })
        .collect();

    Ok(result)
}
