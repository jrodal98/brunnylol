// Aliases are case-insensitive: dd, dD, Dd, and DD are the same
// alias. The canonical stored form is lowercase; typed alias tokens
// (root and nested subcommand) fold at lookup, while arguments after
// the alias keep their case.

mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use tower::ServiceExt;

async fn body_string(resp: axum::response::Response) -> String {
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

fn req(
    method: &str,
    uri: &str,
    session: Option<&str>,
    bearer: Option<&str>,
    content_type: Option<&str>,
    body: Option<&str>,
) -> Request<Body> {
    let mut builder = Request::builder().uri(uri).method(method);
    if let Some(c) = session {
        builder = builder.header("Cookie", c);
    }
    if let Some(t) = bearer {
        builder = builder.header("Authorization", format!("Bearer {}", t));
    }
    if let Some(ct) = content_type {
        builder = builder.header("Content-Type", ct);
    }
    common::add_test_socket_addr(
        builder
            .body(Body::from(body.unwrap_or("").to_string()))
            .unwrap(),
    )
}

fn form_req(method: &str, uri: &str, cookie: Option<&str>, form: &str) -> Request<Body> {
    req(
        method,
        uri,
        cookie,
        None,
        Some("application/x-www-form-urlencoded"),
        Some(form),
    )
}

async fn register_admin(app: &axum::Router) -> String {
    let resp = app
        .clone()
        .oneshot(form_req(
            "POST",
            "/register",
            None,
            "username=admin1&password=testpass123&confirm_password=testpass123",
        ))
        .await
        .unwrap();
    assert!(
        resp.status().is_redirection() || resp.status().is_success(),
        "admin registration failed: {}",
        resp.status()
    );
    resp.headers()
        .get("set-cookie")
        .expect("register should set a session cookie")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn create_api_token(app: &axum::Router, cookie: &str) -> String {
    let resp = app
        .clone()
        .oneshot(form_req(
            "POST",
            "/settings/api-tokens",
            Some(cookie),
            "name=test",
        ))
        .await
        .unwrap();
    assert!(
        resp.status().is_success(),
        "token create: {}",
        resp.status()
    );
    let body = body_string(resp).await;
    let start = body.find("brn_").expect("token fragment shows plaintext");
    body[start..]
        .chars()
        .take_while(|c| *c != '<' && *c != '"' && !c.is_whitespace())
        .collect()
}

async fn create_bookmark(app: &axum::Router, token: &str, json: &str) -> (StatusCode, String) {
    let resp = app
        .clone()
        .oneshot(req(
            "POST",
            "/api/bookmarks",
            None,
            Some(token),
            Some("application/json"),
            Some(json),
        ))
        .await
        .unwrap();
    let status = resp.status();
    (status, body_string(resp).await)
}

async fn search_location(
    app: &axum::Router,
    cookie: Option<&str>,
    q: &str,
) -> (StatusCode, Option<String>) {
    let uri = format!("/search?q={}", urlencoding::encode(q));
    let resp = app
        .clone()
        .oneshot(req("GET", &uri, cookie, None, None, None))
        .await
        .unwrap();
    let status = resp.status();
    let location = resp
        .headers()
        .get("location")
        .map(|v| v.to_str().unwrap().to_string());
    (status, location)
}

#[tokio::test]
async fn test_personal_alias_resolves_in_any_case() {
    let app = common::create_test_app().await;
    let cookie = register_admin(&app).await;
    let token = create_api_token(&app, &cookie).await;

    // Created with mixed case; stored (and reported) lowercase.
    let (status, body) = create_bookmark(
        &app,
        &token,
        r#"{"alias":"Dd","url":"https://example.com/dd","description":"case test"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create Dd failed: {body}");
    assert!(
        body.contains(r#""alias":"dd""#),
        "alias should be stored lowercase, got: {body}"
    );

    for q in ["dd", "dD", "Dd", "DD"] {
        let (status, location) = search_location(&app, Some(&cookie), q).await;
        assert!(status.is_redirection(), "{q} should redirect, got {status}");
        assert_eq!(
            location.as_deref(),
            Some("https://example.com/dd"),
            "{q} should resolve to the dd bookmark"
        );
    }
}

#[tokio::test]
async fn test_arguments_keep_their_case() {
    let app = common::create_test_app().await;
    let cookie = register_admin(&app).await;
    let token = create_api_token(&app, &cookie).await;

    let (status, _) = create_bookmark(
        &app,
        &token,
        r#"{"alias":"Ex","url":"https://example.com","description":"templated","command":"https://example.com/{query}"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // The alias folds; the argument does not.
    let (status, location) = search_location(&app, Some(&cookie), "EX HelloWorld").await;
    assert!(status.is_redirection(), "got {status}");
    assert_eq!(
        location.as_deref(),
        Some("https://example.com/HelloWorld"),
        "argument case must be preserved"
    );
}

#[tokio::test]
async fn test_builtin_alias_resolves_in_any_case() {
    let app = common::create_test_app().await;

    for (q, expected) in [("DDG", "duckduckgo"), ("Gh", "github")] {
        let (status, location) = search_location(&app, None, q).await;
        assert!(status.is_redirection(), "{q} should redirect, got {status}");
        assert!(
            location.as_deref().unwrap_or("").contains(expected),
            "{q} should resolve to {expected}, got {location:?}"
        );
    }
}

#[tokio::test]
async fn test_nested_subcommand_resolves_in_any_case() {
    let app = common::create_test_app().await;
    let cookie = register_admin(&app).await;
    let token = create_api_token(&app, &cookie).await;

    let (status, body) = create_bookmark(
        &app,
        &token,
        r#"{"alias":"Bl","url":"/","description":"brunnylol","nested":[
            {"alias":"M","url":"/manage","description":"manage"}
        ]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create Bl failed: {body}");

    for q in ["bl m", "BL M", "Bl m", "bL M"] {
        let (status, location) = search_location(&app, Some(&cookie), q).await;
        assert!(status.is_redirection(), "{q} should redirect, got {status}");
        assert_eq!(
            location.as_deref(),
            Some("/manage"),
            "{q} should resolve to the child"
        );
    }

    // Bare alias in any case lands on the parent URL.
    let (status, location) = search_location(&app, Some(&cookie), "BL").await;
    assert!(status.is_redirection(), "got {status}");
    assert_eq!(location.as_deref(), Some("/"));
}

#[tokio::test]
async fn test_case_variant_duplicate_conflicts_and_api_folds() {
    let app = common::create_test_app().await;
    let cookie = register_admin(&app).await;
    let token = create_api_token(&app, &cookie).await;

    let (status, _) = create_bookmark(
        &app,
        &token,
        r#"{"alias":"dd","url":"https://example.com/dd","description":"first"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // The same alias in another case is a duplicate, not a new bookmark.
    let (status, _) = create_bookmark(
        &app,
        &token,
        r#"{"alias":"DD","url":"https://example.com/other","description":"dupe"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "DD should conflict with dd");

    // API path parameters fold too.
    let resp = app
        .clone()
        .oneshot(req(
            "GET",
            "/api/bookmarks/DD",
            None,
            Some(&token),
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "GET by DD should find dd");

    let resp = app
        .clone()
        .oneshot(req(
            "DELETE",
            "/api/bookmarks/dD",
            None,
            Some(&token),
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::NO_CONTENT,
        "DELETE by dD should remove dd"
    );
}

#[tokio::test]
async fn test_suggest_matches_any_case() {
    let app = common::create_test_app().await;
    let resp = app
        .clone()
        .oneshot(req("GET", "/api/suggest?q=DD", None, None, None, None))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    assert!(
        body.contains("\"ddg\""),
        "suggest for DD should offer ddg, got: {body}"
    );
}

/// Migration 004 against legacy rows written before the rule:
/// case-variant duplicates collapse to the oldest row, everything
/// left is lowercase, and re-running is a no-op.
#[tokio::test]
async fn test_migration_lowercases_and_dedupes_legacy_rows() {
    let pool = common::setup_test_db().await;

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, is_admin, default_alias)
         VALUES (1, 'legacy', 'x', 1, 'G')",
    )
    .execute(&pool)
    .await
    .unwrap();

    // Two personal bookmarks that are the same alias under the new
    // rule; the first (oldest) must survive.
    for (alias, url) in [
        ("Dd", "https://example.com/kept"),
        ("DD", "https://example.com/dropped"),
    ] {
        sqlx::query(
            "INSERT INTO bookmarks (scope, user_id, alias, bookmark_type, url, description)
             VALUES ('personal', 1, ?, 'nested', ?, 'legacy')",
        )
        .bind(alias)
        .bind(url)
        .execute(&pool)
        .await
        .unwrap();
    }
    let kept_id: i64 = sqlx::query_scalar("SELECT id FROM bookmarks WHERE alias = 'Dd'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let dropped_id: i64 = sqlx::query_scalar("SELECT id FROM bookmarks WHERE alias = 'DD'")
        .fetch_one(&pool)
        .await
        .unwrap();

    // Case-variant children under the kept parent, and a child under
    // the dropped parent (must be removed with it).
    for (parent, alias) in [(kept_id, "Mail"), (kept_id, "mail"), (dropped_id, "X")] {
        sqlx::query(
            "INSERT INTO nested_bookmarks (parent_bookmark_id, alias, url, description, display_order)
             VALUES (?, ?, 'https://example.com/child', 'legacy', 0)",
        )
        .bind(parent)
        .bind(alias)
        .execute(&pool)
        .await
        .unwrap();
    }

    sqlx::query(
        "INSERT INTO user_bookmark_overrides (user_id, builtin_alias, is_disabled)
         VALUES (1, 'GH', 1)",
    )
    .execute(&pool)
    .await
    .unwrap();

    let migration = include_str!("../migrations/004_lowercase_aliases.sql");
    // Twice: the migration runs on every startup, so it must be
    // idempotent.
    for _ in 0..2 {
        sqlx::query(migration).execute(&pool).await.unwrap();
    }

    let aliases: Vec<String> = sqlx::query_scalar("SELECT alias FROM bookmarks ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(aliases, vec!["dd".to_string()], "one lowercase survivor");

    let kept_url: String = sqlx::query_scalar("SELECT url FROM bookmarks WHERE alias = 'dd'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept_url, "https://example.com/kept", "oldest row wins");

    let children: Vec<String> =
        sqlx::query_scalar("SELECT alias FROM nested_bookmarks ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        children,
        vec!["mail".to_string()],
        "children deduped and lowercased; dropped parent's child removed"
    );

    let builtin_alias: String =
        sqlx::query_scalar("SELECT builtin_alias FROM user_bookmark_overrides WHERE user_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(builtin_alias, "gh");

    let default_alias: String = sqlx::query_scalar("SELECT default_alias FROM users WHERE id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(default_alias, "g");
}
