//! Unit tests for the `automation`-derived `session.mutate` grant.

use std::fs;

use tempfile::TempDir;

use super::*;

const ACTION: &str = "session.mutate";

/// An armed exact-city automation scope in the shared `config.toon` shape.
const EXACT: &str = "developerConsole:\n  enabled: false\nautomation:\n  sandbox: true\n  regionId: 6\n  cityId: 34\n  cityUid: 1026\n";

/// An armed sandbox-class scope.
const CLASS: &str =
    "developerConsole:\n  enabled: false\nautomation:\n  sandbox: true\n  sandboxClass: true\n";

/// Write `text` as `<root>/simoder/config.toon` and return the temp root.
fn game_root_with(text: &str) -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let simoder = dir.path().join("simoder");
    fs::create_dir_all(&simoder).expect("simoder dir");
    fs::write(simoder.join("config.toon"), text).expect("config write");
    dir
}

fn resolution(text: &str) -> GrantResolution {
    let dir = game_root_with(text);
    resolve_with(Some(dir.path()))
}

/// The shared document path and ceiling are the contract documented for operators.
#[test]
fn config_path_and_size_ceiling_are_pinned() {
    assert_eq!(CONFIG_TOON_RELATIVE_PATH, "simoder/config.toon");
    assert_eq!(MAX_CONFIG_TOON_FILE_BYTES, 1024 * 1024);
}

/// Nothing declared: mutations are denied and the report says so.
#[test]
fn default_is_disabled_without_a_declaration() {
    let dir = tempfile::tempdir().expect("temp dir");
    let resolved = resolve_with(Some(dir.path()));
    assert!(!resolved.game_actions);
    assert_eq!(resolved.source, GrantSource::Default);
    let (level, message) = resolved.startup_log();
    assert_eq!(level, "info");
    assert!(
        message.contains("game-actions=disabled(default)"),
        "{message}"
    );
}

/// A host document without an `automation` table is not a declaration.
#[test]
fn host_config_without_automation_table_is_not_configured() {
    let resolved = resolution("developerConsole:\n  enabled: false\n");
    assert!(!resolved.game_actions);
    assert_eq!(resolved.source, GrantSource::Default);
}

/// The armed exact-city scope is the single source of the `session.mutate` grant.
#[test]
fn armed_exact_city_automation_grants_session_mutate() {
    let resolved = resolution(EXACT);
    assert!(resolved.game_actions);
    assert_eq!(resolved.source, GrantSource::Automation);
    let (level, message) = resolved.startup_log();
    assert_eq!(level, "info");
    assert!(
        message.contains("game-actions=configured(automation)"),
        "{message}"
    );
}

/// The sandbox-class form arms the grant as well, matching the host's `is_armed` predicate.
#[test]
fn armed_sandbox_class_automation_grants_session_mutate() {
    let resolved = resolution(CLASS);
    assert!(resolved.game_actions);
    assert_eq!(resolved.source, GrantSource::Automation);
    assert!(
        resolved
            .startup_log()
            .1
            .contains("game-actions=configured(automation)")
    );
}

/// `sandbox: false` is valid (staged ids are allowed) but never arms mutations, and the sandbox
/// class allowance without `sandbox: true` is invalid.
#[test]
fn a_valid_but_unarmed_scope_denies_without_an_invalid_declaration() {
    for text in [
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: false\n",
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: false\n  regionId: 6\n  cityId: 34\n  cityUid: 1026\n",
    ] {
        let resolved = resolution(text);
        assert!(!resolved.game_actions, "{text:?} must not grant");
        assert_eq!(resolved.source, GrantSource::Default, "{text:?}");
        assert!(
            resolved
                .startup_log()
                .1
                .contains("game-actions=disabled(default)"),
            "{text:?}"
        );
    }
}

/// An incomplete, partial, contradictory or misspelled automation scope is treated exactly like
/// the host: the declaration fails validation and mutations stay denied (fail closed, `WARN`).
#[test]
fn invalid_automation_scopes_deny_and_fail_closed() {
    for text in [
        "automation:\n  sandbox: true\n",
        "automation:\n  sandbox: true\n  regionId: 6\n",
        "automation:\n  sandbox: true\n  regionId: 6\n  cityId: 34\n",
        "automation:\n  sandbox: true\n  cityId: 34\n  cityUid: 1026\n",
        "automation:\n  sandbox: true\n  sandboxClass: true\n  regionId: 6\n",
        "automation:\n  sandbox: true\n  sandboxClass: true\n  regionId: 6\n  cityId: 34\n",
        "automation:\n  sandbox: false\n  sandboxClass: true\n",
        "automation:\n  sandboxClass: true\n",
        "automation:\n  sandbox: true\n  region: 6\n",
        "automation:\n  sandbox: true\n  sandboxClasses: true\n",
        "automation:\n  sandbox: true\n  regionId: 0\n  cityId: 34\n  cityUid: 1026\n",
        "automation:\n  sandbox: true\n  regionId: 6\n  cityId: 0\n  cityUid: 1026\n",
        "automation:\n  sandbox: true\n  regionId: 6\n  cityId: 34\n  cityUid: 0\n",
        "automation:\n  sandbox: \"true\"\n  regionId: 6\n  cityId: 34\n  cityUid: 1026\n",
        "automation:\n  sandbox: true\n  regionId: 6\n  cityId: 34\n  cityUid: 1026\n  extra: 1\n",
        "automation: true\n",
    ] {
        let resolved = resolution(text);
        assert!(!resolved.game_actions, "{text:?} must not grant");
        assert_eq!(
            resolved.source,
            GrantSource::InvalidConfig,
            "{text:?} must fail closed"
        );
        let (level, message) = resolved.startup_log();
        assert_eq!(level, "warn", "{text:?}");
        assert!(message.contains("denied(config-invalid)"), "{message}");
    }
}

/// The snake_case aliases accepted by the host are accepted here too.
#[test]
fn snake_case_automation_aliases_are_accepted() {
    let resolved = resolution(
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: true\n  region_id: 6\n  city_id: 34\n  city_uid: 1026\n",
    );
    assert!(resolved.game_actions);
    assert_eq!(resolved.source, GrantSource::Automation);

    let class = resolution(
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: true\n  sandbox_class: true\n",
    );
    assert!(class.game_actions);
    assert_eq!(class.source, GrantSource::Automation);
}

/// The retired `mcp.allowGameActions` table never grants anything; a valid `automation` scope
/// still grants even when a legacy `mcp` table sits beside it.
#[test]
fn retired_mcp_table_never_grants_and_is_ignored() {
    for text in [
        "developerConsole:\n  enabled: false\nmcp:\n  allowGameActions: true\n",
        "mcp:\n  allow_game_actions: true\n",
        "mcp: true\n",
        "automation:\n  sandbox: false\nmcp:\n  allowGameActions: true\n",
    ] {
        let resolved = resolution(text);
        assert!(!resolved.game_actions, "{text:?} must not grant");
        assert_eq!(
            resolved.source,
            GrantSource::Default,
            "{text:?} must be ignored, not invalid"
        );
    }

    let both = resolution(&format!("{EXACT}mcp:\n  allowGameActions: false\n"));
    assert!(both.game_actions, "the armed automation scope still grants");
    assert_eq!(both.source, GrantSource::Automation);
}

/// Malformed documents deny; they never fall through to a permissive default.
#[test]
fn malformed_config_fails_closed() {
    for text in [
        "automation: [oops\n",
        "automation:\n  sandbox: true\n  [oops\n",
        "[oops\n",
    ] {
        let resolved = resolution(text);
        assert!(!resolved.game_actions, "{text:?} must not grant");
        assert_eq!(
            resolved.source,
            GrantSource::InvalidConfig,
            "{text:?} must fail closed"
        );
        let (level, message) = resolved.startup_log();
        assert_eq!(level, "warn");
        assert!(message.contains("denied(config-invalid)"), "{message}");
    }
}

/// An empty document declares nothing, so it denies like an absent document.
#[test]
fn empty_config_declares_nothing() {
    let resolved = resolution("");
    assert!(!resolved.game_actions);
    assert_eq!(resolved.source, GrantSource::Default);
}

/// An unreadable or oversized document denies as well; the loader never truncates a file.
#[test]
fn oversized_config_fails_closed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let simoder = dir.path().join("simoder");
    fs::create_dir_all(&simoder).expect("simoder dir");
    let file = fs::File::create(simoder.join("config.toon")).expect("config create");
    file.set_len(MAX_CONFIG_TOON_FILE_BYTES as u64 + 1)
        .expect("extend config");
    let resolved = resolve_with(Some(dir.path()));
    assert!(!resolved.game_actions);
    assert_eq!(resolved.source, GrantSource::InvalidConfig);
    let error = load_automation_grant(dir.path()).expect_err("oversized document is rejected");
    assert!(matches!(error, GrantsConfigError::Oversized));
}

/// A document that is not UTF-8 denies instead of being lossily decoded.
#[test]
fn non_utf8_config_fails_closed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let simoder = dir.path().join("simoder");
    fs::create_dir_all(&simoder).expect("simoder dir");
    fs::write(simoder.join("config.toon"), [0xFF, 0xFE, 0x00]).expect("config write");
    let resolved = resolve_with(Some(dir.path()));
    assert!(!resolved.game_actions);
    assert_eq!(resolved.source, GrantSource::InvalidConfig);
}

/// An unavailable game root leaves mutations denied and names the reason.
#[test]
fn unavailable_game_root_denies_and_reports_detail() {
    let resolved = resolve_with(None);
    assert!(!resolved.game_actions);
    assert_eq!(resolved.source, GrantSource::Default);
    let (_level, message) = resolved.startup_log();
    assert!(message.contains("disabled(default)"), "{message}");
    assert!(message.contains("game root unavailable"), "{message}");
}

/// The bootstrap grant list carries `session.mutate` only when the armed automation scope grants
/// it, and always carries every other built-in grant.
#[test]
fn grant_list_includes_session_mutate_only_when_armed() {
    let denied = resolve_with(None);
    let denied_grants = denied.grant_ids();
    assert!(!denied_grants.iter().any(|grant| grant == ACTION));
    assert_eq!(denied_grants.len(), McpGrant::VARIANTS.len() - 1);
    for grant in McpGrant::VARIANTS {
        if *grant != McpGrant::SessionMutate {
            assert!(
                denied_grants.iter().any(|id| id == grant.as_str()),
                "missing {}",
                grant.as_str()
            );
        }
    }

    let dir = game_root_with(EXACT);
    let armed = resolve_with(Some(dir.path()));
    let armed_grants = armed.grant_ids();
    assert!(armed_grants.iter().any(|grant| grant == ACTION));
    assert_eq!(armed_grants.len(), McpGrant::VARIANTS.len());
    for grant in McpGrant::VARIANTS {
        assert!(
            armed_grants.iter().any(|id| id == grant.as_str()),
            "missing {}",
            grant.as_str()
        );
    }
}

/// The bootstrap session registered with the resolved grant list is admitted for `session.mutate`
/// only when the armed automation scope grants it.
#[test]
fn registry_session_holds_session_mutate_only_when_armed() {
    let mut auth = crate::auth::McpAuthManager::new(1);
    let denied = resolve_with(None);
    auth.register_session("session", "client", "token", true, denied.grant_ids());
    let required = [ACTION.to_owned()];
    assert!(auth.authorize_call("session", "token", &required).is_err());

    let dir = game_root_with(EXACT);
    let armed = resolve_with(Some(dir.path()));
    auth.register_session("session", "client", "token", true, armed.grant_ids());
    assert!(auth.authorize_call("session", "token", &required).is_ok());
}

/// The host's strict schema added `allowPromptOutsideScope` and `promptTimeoutSeconds` to the
/// `automation` table. The MCP grant parser has the same schema, so a config using the prompt
/// keys still grants `session.mutate`; the keys never change the grant decision themselves.
#[test]
fn prompt_keys_are_accepted_and_do_not_change_the_grant() {
    let exact = format!("{EXACT}allowPromptOutsideScope: false\npromptTimeoutSeconds: 30\n");
    let resolved = resolution(&exact);
    assert!(
        resolved.game_actions,
        "prompt keys must not withhold the grant"
    );
    assert_eq!(resolved.source, GrantSource::Automation);
    assert!(
        resolved
            .startup_log()
            .1
            .contains("game-actions=configured(automation)")
    );

    // snake_case and the host's `promptOutsideScope` alias are accepted too.
    let snake = resolution(
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: true\n  sandbox_class: true\n  allow_prompt_outside_scope: false\n  prompt_timeout_seconds: 600\n",
    );
    assert!(snake.game_actions);
    assert_eq!(snake.source, GrantSource::Automation);
    let alias = resolution(
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: true\n  sandboxClass: true\n  promptOutsideScope: false\n  promptTimeoutSeconds: 10\n",
    );
    assert!(alias.game_actions);
    assert_eq!(alias.source, GrantSource::Automation);

    // Prompt keys alone are a valid unarmed declaration: they neither grant nor invalidate.
    for text in [
        "developerConsole:\n  enabled: false\nautomation:\n  allowPromptOutsideScope: true\n  promptTimeoutSeconds: 120\n",
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: false\n  allowPromptOutsideScope: false\n  promptTimeoutSeconds: 30\n",
    ] {
        let resolved = resolution(text);
        assert!(!resolved.game_actions, "{text:?} must not grant");
        assert_eq!(resolved.source, GrantSource::Default, "{text:?}");
    }
}

/// The prompt keys are as strict as the host's: a timeout outside `10..=600`, a wrong value type
/// or an unknown field fails the declaration and denies fail-closed.
#[test]
fn invalid_prompt_keys_fail_closed() {
    for text in [
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: true\n  sandboxClass: true\n  promptTimeoutSeconds: 9\n",
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: true\n  sandboxClass: true\n  promptTimeoutSeconds: 601\n",
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: true\n  sandboxClass: true\n  promptTimeoutSeconds: \"120\"\n",
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: true\n  sandboxClass: true\n  allowPromptOutsideScope: 1\n",
        "developerConsole:\n  enabled: false\nautomation:\n  sandbox: true\n  sandboxClass: true\n  promptTimeouts: 30\n",
    ] {
        let resolved = resolution(text);
        assert!(!resolved.game_actions, "{text:?} must not grant");
        assert_eq!(
            resolved.source,
            GrantSource::InvalidConfig,
            "{text:?} must fail closed"
        );
        let (level, message) = resolved.startup_log();
        assert_eq!(level, "warn");
        assert!(message.contains("denied(config-invalid)"), "{message}");
    }
}

/// `bounded` keeps short strings intact and never splits a UTF-8 sequence.
#[test]
fn bounded_truncates_on_character_boundaries() {
    assert_eq!(bounded("short", 16), "short");
    assert_eq!(bounded("abcdef", 3), "abc…");
    assert_eq!(bounded("żółw", 2), "żó…");
}
