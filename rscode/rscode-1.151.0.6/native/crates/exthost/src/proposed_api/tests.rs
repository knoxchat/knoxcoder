use serde_json::{Value, json};

use super::{ALL_API_PROPOSALS, Environment, ProposedApi, argv_json_arguments, enabled_proposed_api};

fn built(quality: Option<&str>, is_extension_development: bool, enabled_proposed_api: Option<Vec<String>>) -> ProposedApi {
    ProposedApi::new(&Environment { is_built: true, is_extension_development, quality, enabled_proposed_api }, &json!({ "pub.listed": ["activeComment"] }))
}

fn extension(id: &str, is_builtin: bool, proposals: &[&str]) -> Value {
    json!({ "identifier": { "value": id }, "isBuiltin": is_builtin, "enabledApiProposals": proposals })
}

fn enabled_after(proposed_api: &ProposedApi, mut description: Value) -> (Value, Vec<String>) {
    let errors = proposed_api.update(&mut description);
    (description["enabledApiProposals"].clone(), errors)
}

#[test]
fn reads_the_extensions_of_enable_proposed_api() {
    let args = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
    assert_eq!(enabled_proposed_api(&args(&["app", "folder"])), None);
    assert_eq!(enabled_proposed_api(&args(&["app", "--enable-proposed-api", "--verbose"])), Some(vec![]));
    assert_eq!(enabled_proposed_api(&args(&["app", "--enable-proposed-api=a.b", "--enable-proposed-api", "c.d"])), Some(vec!["a.b".into(), "c.d".into()]));
}

#[test]
fn argv_json_enables_the_proposals_of_the_extensions_it_lists() {
    let dir = std::env::temp_dir().join(format!("argv-enable-proposed-api-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("argv.json");
    let read = |content: &str| {
        std::fs::write(&file, content).unwrap();
        argv_json_arguments(&file)
    };
    // As upstream, ids that are empty or no strings are skipped.
    let arguments = read("{\n\t// comment\n\t\"enable-proposed-api\": [\"Pub.User\", \"\", 1, \"pub.second\"],\n}\n");
    assert_eq!(arguments, ["--enable-proposed-api", "Pub.User", "--enable-proposed-api", "pub.second"]);
    // They add to the command line's.
    let args = [vec!["app".to_string(), "--enable-proposed-api=a.b".to_string()], arguments].concat();
    let enabled = enabled_proposed_api(&args);
    assert_eq!(enabled, Some(vec!["a.b".into(), "Pub.User".into(), "pub.second".into()]));
    let stable = built(Some("stable"), false, enabled);
    assert_eq!(enabled_after(&stable, extension("pub.user", false, &["activeComment"])).0, json!(["activeComment"]));
    assert_eq!(enabled_after(&stable, extension("pub.other", false, &["activeComment"])).0, json!([]));
    // Only the bare command line flag enables every extension: an empty array, another type or no key add nothing.
    for content in ["{ \"enable-proposed-api\": [] }", "{ \"enable-proposed-api\": true }", "{ \"enable-proposed-api\": \"pub.user\" }", "{ \"locale\": \"en\" }", ""] {
        assert_eq!(read(content), Vec::<String>::new(), "{content}");
    }
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(argv_json_arguments(&file), Vec::<String>::new());
}

#[test]
fn reads_every_proposal_that_exists() {
    assert_eq!(ALL_API_PROPOSALS.len(), 192);
    assert!(ALL_API_PROPOSALS.contains("activeComment"));
}

#[test]
fn a_built_stable_build_takes_the_proposals_of_an_extension_unless_developing_it_with_the_flag() {
    let user = extension("Pub.User", false, &["activeComment", "agentEditorComments"]);
    let (enabled, errors) = enabled_after(&built(Some("stable"), false, None), user.clone());
    assert_eq!(enabled, json!([]));
    assert_eq!(errors, ["Extension 'Pub.User CANNOT USE these API proposals 'activeComment, agentEditorComments'. You MUST start in extension development mode or use the --enable-proposed-api command line flag"]);
    // Developing an extension against a stable build does not allow proposed API either.
    assert_eq!(enabled_after(&built(Some("stable"), true, None), user.clone()).0, json!([]));
    assert_eq!(enabled_after(&built(Some("stable"), false, Some(vec!["pub.user".into()])), user.clone()).0, json!(["activeComment", "agentEditorComments"]));
    assert_eq!(enabled_after(&built(Some("stable"), false, Some(vec![])), user.clone()).0, json!(["activeComment", "agentEditorComments"]));
    assert_eq!(enabled_after(&built(Some("stable"), false, Some(vec!["pub.other".into()])), user).0, json!([]));
}

#[test]
fn a_built_insider_build_allows_proposals_to_an_extension_under_development_only() {
    let user = extension("pub.user", false, &["activeComment"]);
    assert_eq!(enabled_after(&built(Some("insider"), false, None), user.clone()).0, json!([]));
    assert_eq!(enabled_after(&built(Some("insider"), true, None), user).0, json!(["activeComment"]));
}

#[test]
fn a_dev_build_allows_every_declared_proposal_that_exists() {
    let dev = ProposedApi::unbuilt();
    let (enabled, errors) = enabled_after(&dev, extension("pub.user", false, &["activeComment", "finalizedLongAgo"]));
    assert_eq!(enabled, json!(["activeComment"]));
    assert_eq!(errors, ["Extension 'pub.user' wants API proposal 'finalizedLongAgo' but that proposal DOES NOT EXIST. Likely, the proposal has been finalized (check 'vscode.d.ts') or was abandoned."]);
}

#[test]
fn product_json_replaces_the_proposals_of_a_listed_extension() {
    let listed = extension("pub.listed", false, &["activeComment", "agentEditorComments"]);
    let (enabled, errors) = enabled_after(&built(Some("stable"), false, None), listed.clone());
    assert_eq!(enabled, json!(["activeComment"]));
    assert!(errors[0].starts_with("Extension 'pub.listed' appears in product.json but enables LESS API proposals than the extension wants."), "{errors:?}");
    assert_eq!(enabled_after(&built(Some("insider"), true, None), listed).0, json!(["activeComment", "agentEditorComments"]));
    assert_eq!(enabled_after(&built(Some("stable"), false, None), extension("pub.listed", false, &[])).0, json!(["activeComment"]));
}

#[test]
fn built_ins_and_the_hard_coded_exception_keep_their_proposals() {
    let stable = built(Some("stable"), false, None);
    assert_eq!(enabled_after(&stable, extension("vscode.git", true, &["activeComment"])).0, json!(["activeComment"]));
    assert_eq!(enabled_after(&stable, extension("ms-vscode.vscode-team-tools", false, &["activeComment"])).0, json!(["activeComment"]));
}
