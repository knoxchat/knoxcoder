use super::*;
use serde_json::{Value as Json, json};

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

/// The parsed arguments as JSON without the false booleans, as argv.ts's object reads once those are dropped.
fn to_json(parsed: &ParsedArgs) -> Json {
    let mut object = serde_json::Map::new();
    object.insert("_".into(), json!(parsed.positional));
    for (id, value) in &parsed.values {
        let value = match value {
            Value::Bool(false) => continue,
            Value::Bool(true) => json!(true),
            Value::Str(text) => json!(text),
            Value::List(items) => json!(items),
        };
        object.insert(id.clone(), value);
    }
    if let Some((command, options)) = &parsed.subcommand {
        object.insert(command.clone(), to_json(options));
    }
    Json::Object(object)
}

fn assert_parse(args: &[&str], expected: Json, warnings: &[&str]) {
    let mut reporter = Reporter { warnings: Vec::new(), command: None };
    let parsed = parse_args(&strings(args), &OPTIONS.iter().collect::<Vec<_>>(), &mut reporter);
    assert_eq!((to_json(&parsed), reporter.warnings), (expected, warnings.iter().map(|warning| warning.to_string()).collect::<Vec<_>>()), "{args:?}");
}

const UNKNOWN: &str = "is not in the list of known options, but still passed to Electron/Chromium.";

// Expected values from upstream `parseArgs(args, OPTIONS)` run under bun on the same arguments.
#[test]
fn parses_the_command_line_as_upstream_argv() {
    assert_parse(&["-g", "a.txt:3:4", "-n"], json!({ "_": ["a.txt:3:4"], "goto": true, "new-window": true }), &[]);
    assert_parse(&["--diff", "a", "b", "--wait"], json!({ "_": ["a", "b"], "diff": true, "wait": true }), &[]);
    assert_parse(&["-d", "a", "b"], json!({ "_": ["a", "b"], "diff": true }), &[]);
    assert_parse(&["-m", "a", "b", "c", "d"], json!({ "_": ["a", "b", "c", "d"], "merge": true }), &[]);
    assert_parse(&["-a", "folder", "-r"], json!({ "_": ["folder"], "add": true, "reuse-window": true }), &[]);
    assert_parse(&["-", "--wait"], json!({ "_": ["-"], "wait": true }), &[]);
    assert_parse(&["-wn", "x"], json!({ "_": ["x"], "new-window": true, "wait": true }), &[]);
    assert_parse(&["--locale", "de", "file"], json!({ "_": ["file"], "locale": "de" }), &[]);
    assert_parse(&["--locale"], json!({ "_": [] }), &["Option 'locale' requires a non empty value. Ignoring the option."]);
    assert_parse(&["--profile", "p", "--profile", "q"], json!({ "_": [], "profile": "q" }), &["Option 'profile' is defined more than once. Using value 'q'."]);
    assert_parse(&["--unknown", "value", "file"], json!({ "_": ["file"] }), &[&format!("Warning: 'unknown' {UNKNOWN}")]);
    assert_parse(&["--no-sandbox", "x"], json!({ "_": ["x"], "no-sandbox": true }), &[]);
    assert_parse(&["--extensionHomePath", "/e"], json!({ "_": [], "extensions-dir": "/e" }), &["Option 'extensionHomePath' is deprecated: Use extensions-dir instead."]);
    assert_parse(&["--log", "trace", "--log", "x:debug"], json!({ "_": [], "log": ["trace", "x:debug"] }), &[]);
    assert_parse(&["tunnel", "--foo"], json!({ "_": [], "tunnel": { "_": [] } }), &[]);
    assert_parse(&["chat", "-m", "ask", "hello", "--verbose"], json!({ "_": [], "chat": { "_": ["hello"], "verbose": true, "mode": "ask" } }), &[]);
    assert_parse(&["--", "--wait", "x"], json!({ "_": ["--wait", "x"] }), &[]);
    // Upstream's value is the number 5; the port keeps numbers as text, as truthy.
    assert_parse(&["-w5"], json!({ "_": [], "wait": "5" }), &[]);
    assert_parse(&["--wait=false", "f"], json!({ "_": ["f"] }), &[]);
    assert_parse(&["chat", "--foo"], json!({ "_": [], "chat": { "_": [] } }), &["Warning: 'foo' is not in the list of known options for subcommand 'chat'"]);
}

#[test]
fn early_user_data_dir_matches_the_cli_parser() {
    let cases: &[(&[&str], Option<&str>)] = &[
        (&["--user-data-dir", "first profile"], Some("first profile")),
        (&["--user-data-dir=profile=one"], Some("profile=one")),
        (&["--user-data-dir", "first", "--user-data-dir=second"], Some("second")),
        (&["--user-data-dir=first", "--user-data-dir", "second"], Some("second")),
        (&["--", "--user-data-dir", "not an option"], None),
        (&["--user-data-dir", "--version"], None),
        (&["--list-extensions", "--user-data-dir=first", "--user-data-dir="], None),
    ];
    for &(args, expected) in cases {
        let args = strings(args);
        assert_eq!(user_data_dir(&args).as_deref(), expected, "{args:?}");
        assert_eq!(parse_and_validate(&args).unwrap().0.non_empty_string("user-data-dir"), expected, "{args:?}");
    }
    for id in ["extensions-dir", "shared-data-dir"] {
        let args = [format!("--{id}=first"), format!("--{id}=")];
        assert_eq!(parse_and_validate(&args).unwrap().0.non_empty_string(id), None, "{args:?}");
    }
}

#[test]
fn a_no_key_boolean_is_set_without_an_empty_value_error() {
    // argv.test.ts: vscode#199664.
    assert_parse(&["--no-proxy-server"], json!({ "_": [], "no-proxy-server": true }), &[]);
    assert_parse(&["--proxy-server=http://proxy.example.com:8080"], json!({ "_": [], "proxy-server": "http://proxy.example.com:8080" }), &[]);
    assert_parse(&["--no-proxy-server", "--proxy-server=http://proxy.example.com:8080"], json!({ "_": [], "no-proxy-server": true, "proxy-server": "http://proxy.example.com:8080" }), &[]);
}

#[test]
fn the_ports_own_flags_take_their_values() {
    assert_parse(&["--theme", "Dark", "--node", "folder", "--screenshot", "/tmp/a.png"], json!({ "_": ["folder"], "theme": "Dark", "node": true, "screenshot": "/tmp/a.png" }), &[]);
}

#[test]
fn goto_mode_validates_its_arguments() {
    assert!(parse_and_validate(&strings(&["-g", "a.txt:3:4", "C:b.txt:1", "c.txt", "d.txt:"])).is_ok());
    let error = parse_and_validate(&strings(&["-g", "a.txt:x"])).unwrap_err();
    assert_eq!(error, "Arguments in `--goto` mode should be in the format of `FILE(:LINE(:CHARACTER))`.");
    // The regex reads `a:` as a drive, as bun does.
    assert!(parse_and_validate(&strings(&["-g", "a:1:2:3"])).is_ok());
    assert!(parse_and_validate(&strings(&["-g", "ab:1:2:3"])).is_err());
    assert!(parse_and_validate(&strings(&["-g", "x::"])).is_ok());
    assert!(parse_and_validate(&strings(&["a.txt:x"])).is_ok(), "only `--goto` validates");
}

#[test]
fn goto_paths_split_into_file_line_and_column() {
    assert_eq!(parse_line_and_column_aware("/a/b.txt:3:4").unwrap(), ("/a/b.txt".into(), Some(3), Some(4)));
    assert_eq!(parse_line_and_column_aware("/a/b.txt:3").unwrap(), ("/a/b.txt".into(), Some(3), Some(1)));
    assert_eq!(parse_line_and_column_aware("/a/b.txt").unwrap(), ("/a/b.txt".into(), None, None));
    assert!(parse_line_and_column_aware("3:4").is_err());
}

fn test_option(id: &'static str, description: &'static str) -> Opt {
    string(id).desc(description)
}

#[test]
fn format_options_as_upstream() {
    // argv.test.ts `formatOptions`.
    let add = test_option("add", "bar");
    assert_eq!(format_options(&[&add], 80), ["  --add        bar"]);
    let (wait, trace) = (test_option("wait", "ba"), test_option("trace", "b"));
    assert_eq!(format_options(&[&add, &wait, &trace], 80), ["  --add        bar", "  --wait       ba", "  --trace      b"]);
    let long = test_option("add", "bar bar bar bar bar bar bar bar bar ");
    assert_eq!(format_options(&[&long], 40), ["  --add        bar bar bar bar bar bar", "               bar bar bar"]);
    assert_eq!(format_options(&[&long], 30), ["  --add", "      bar bar bar bar bar bar bar bar bar "]);
}

#[test]
fn add_arg_goes_before_the_end_of_arguments_marker() {
    let added = |argv: &[&str], args: &[&str]| {
        let mut argv = strings(argv);
        add_arg(&mut argv, args);
        argv
    };
    assert_eq!(added(&[], &["foo"]), ["foo"]);
    assert_eq!(added(&[], &["foo", "bar"]), ["foo", "bar"]);
    assert_eq!(added(&["foo"], &["bar"]), ["foo", "bar"]);
    assert_eq!(added(&["--wait"], &["bar"]), ["--wait", "bar"]);
    assert_eq!(added(&["--wait", "--", "--foo"], &["bar"]), ["--wait", "bar", "--", "--foo"]);
    assert_eq!(added(&["--", "--foo"], &["bar"]), ["bar", "--", "--foo"]);
}

/// argvHelper.ts `parseAndValidate` warnings and the `--goto` error.
#[test]
fn argv_warnings_follow_the_display_language_pack() {
    let _pack = crate::nls::test_pack::set(json!({
        "vs/platform/environment/node/argvHelper": {
            "unknownOption": "Ostrzeżenie: '{0}' nie znajduje się na liście znanych opcji, ale nadal jest przekazywana do Electron/Chromium.",
            "unknownSubCommandOption": "Ostrzeżenie: '{0}' nie znajduje się na liście znanych opcji podpolecenia '{1}'",
            "gotoValidation": "Argumenty w trybie `--goto` powinny mieć format `FILE(:LINE(:CHARACTER))`.",
            "emptyValue": "Opcja '{0}' wymaga wartości niepustej. Ignorowanie opcji.",
            "multipleValues": "Opcja '{0}' jest zdefiniowana więcej niż raz. Używanie wartości '{1}'.",
            "deprecatedArgument": "Opcja '{0}' jest przestarzała: {1}",
        },
        "vs/platform/environment/node/argv": { "deprecated.useInstead": "Użyj {0} zamiast tego." },
    }));
    assert_parse(&["--foo"], json!({ "_": [] }), &["Ostrzeżenie: 'foo' nie znajduje się na liście znanych opcji, ale nadal jest przekazywana do Electron/Chromium."]);
    assert_parse(&["chat", "--foo"], json!({ "_": [], "chat": { "_": [] } }), &["Ostrzeżenie: 'foo' nie znajduje się na liście znanych opcji podpolecenia 'chat'"]);
    assert_parse(&["--locale"], json!({ "_": [] }), &["Opcja 'locale' wymaga wartości niepustej. Ignorowanie opcji."]);
    assert_parse(&["--profile", "p", "--profile", "q"], json!({ "_": [], "profile": "q" }), &["Opcja 'profile' jest zdefiniowana więcej niż raz. Używanie wartości 'q'."]);
    assert_parse(&["--extensionHomePath", "/e"], json!({ "_": [], "extensions-dir": "/e" }), &["Opcja 'extensionHomePath' jest przestarzała: Użyj extensions-dir zamiast tego."]);
    assert_eq!(parse_and_validate(&strings(&["-g", "a.txt:x"])).unwrap_err(), "Argumenty w trybie `--goto` powinny mieć format `FILE(:LINE(:CHARACTER))`.");
}

#[test]
fn links_are_taken_out_of_the_arguments() {
    let take = |args: &[&str]| take_urls(&strings(args));
    let link = "knoxcoder://vscode.knox/open-chat";
    assert_eq!(take(&["app", "--open-url", link]), (strings(&["app"]), strings(&[link])));
    assert_eq!(take(&["app", "--open-url", "--", link]), (strings(&["app"]), strings(&[link])));
    assert_eq!(take(&["app", "--open-url", link, "knox://x", "--wait", "a.txt"]), (strings(&["app", "--wait", "a.txt"]), strings(&[link, "knox://x"])));
    assert_eq!(take(&["app", "--open-url"]), (strings(&["app"]), Vec::new()));
    assert_eq!(take(&["app", "a.txt"]), (strings(&["app", "a.txt"]), Vec::new()));
}
