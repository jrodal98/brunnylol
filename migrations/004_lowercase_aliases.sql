-- Aliases are case-insensitive; the canonical stored form is
-- lowercase. This migration canonicalizes rows written before that
-- rule existed. Like the other migrations it is idempotent and runs
-- on every startup: after the first pass nothing matches the WHERE
-- clauses and the dedupe keeps the single row per group.
--
-- If case-variant duplicates exist (both 'dd' and 'DD' for the same
-- scope/user), they are the same alias under the new rule, so all
-- but the oldest are removed first — otherwise the UPDATE below
-- would violate UNIQUE(scope, user_id, alias) and fail startup.
-- Dependents are deleted explicitly rather than relying on FK
-- cascade, which depends on the connection's foreign_keys pragma.

DELETE FROM nested_bookmarks
WHERE parent_bookmark_id IN (
    SELECT id FROM bookmarks
    WHERE id NOT IN (
        SELECT MIN(id) FROM bookmarks
        GROUP BY scope, IFNULL(user_id, -1), LOWER(alias)
    )
);

DELETE FROM bookmark_usage
WHERE bookmark_id IN (
    SELECT id FROM bookmarks
    WHERE id NOT IN (
        SELECT MIN(id) FROM bookmarks
        GROUP BY scope, IFNULL(user_id, -1), LOWER(alias)
    )
);

DELETE FROM bookmarks
WHERE id NOT IN (
    SELECT MIN(id) FROM bookmarks
    GROUP BY scope, IFNULL(user_id, -1), LOWER(alias)
);

UPDATE bookmarks SET alias = LOWER(alias) WHERE alias != LOWER(alias);

-- Same treatment for nested subcommand aliases.
DELETE FROM nested_bookmarks
WHERE id NOT IN (
    SELECT MIN(id) FROM nested_bookmarks
    GROUP BY parent_bookmark_id, LOWER(alias)
);

UPDATE nested_bookmarks SET alias = LOWER(alias) WHERE alias != LOWER(alias);

-- Disabled-global overrides key on the built-in's alias.
DELETE FROM user_bookmark_overrides
WHERE id NOT IN (
    SELECT MIN(id) FROM user_bookmark_overrides
    GROUP BY user_id, LOWER(builtin_alias)
);

UPDATE user_bookmark_overrides
SET builtin_alias = LOWER(builtin_alias)
WHERE builtin_alias != LOWER(builtin_alias);

-- A user's default alias names another alias, so it folds too.
UPDATE users
SET default_alias = LOWER(default_alias)
WHERE default_alias IS NOT NULL AND default_alias != LOWER(default_alias);
