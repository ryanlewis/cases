//! A build without the `remote` feature, as a release is: it has no remote
//! stores and no login, and says so rather than reaching for a server.
#![cfg(not(feature = "remote"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test panics to fail; clippy exempts #[test] functions but not the helpers here"
)]

mod common;

use common::Env;

#[test]
fn a_server_or_a_store_s_address_is_refused() {
    let mut env = Env::new();

    let out = env.run(["--store", "https://cases.example/me", "list"]);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(
        out.stderr.contains("built without remote stores"),
        "{out:?}"
    );
    // It says what to use for a cases serve on another machine.
    let out = env.run(["--store", "http://devbox:7338", "list"]);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(
        out.stderr.contains("built without remote stores")
            && out.stderr.contains("forward or $CASES_FORWARD"),
        "{out:?}"
    );

    env.config("server = \"https://cases.example\"\n");
    let out = env.run(["list"]);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(out.stderr.contains("the config file's server"), "{out:?}");

    env.config("");
    env.set("CASES_SERVER", "https://cases.example");
    let out = env.run(["list"]);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(out.stderr.contains("CASES_SERVER"), "{out:?}");
    assert!(out.stderr.contains("forward or $CASES_FORWARD"), "{out:?}");

    // A path still wins over a server, and is used.
    let out = env.run(env.store_args(&["list"]));
    assert_eq!(out.code, 0, "{out:?}");
}

#[test]
fn there_is_no_login_logout_or_stores() {
    let env = Env::new();
    for command in ["login", "logout", "stores"] {
        let out = env.run([command]);
        assert_eq!(out.code, 1, "{command}: {out:?}");
        assert!(out.stderr.contains("unrecognized subcommand"), "{out:?}");
    }
}

#[test]
fn the_help_and_the_config_name_no_server() {
    let env = Env::new();
    let help = env.run(["--help"]).stdout;
    assert!(help.contains("--store"), "{help}");
    assert!(!help.contains("CASES_SERVER"), "{help}");
    assert!(!help.contains("https://"), "{help}");

    let out = env.run(["config", "show"]);
    assert_eq!(out.code, 0, "{out:?}");
    for key in ["server", "default-store", "token-file"] {
        assert!(
            !out.stdout
                .lines()
                .any(|line| line.split_whitespace().next() == Some(key)),
            "{key}: {out:?}"
        );
    }

    assert_eq!(env.run(["config", "init"]).code, 0);
    let path = env.path("config").join("cases").join("config.toml");
    let template = std::fs::read_to_string(path).unwrap();
    for key in ["server", "default-store", "token-file"] {
        assert!(
            !template.contains(&format!("# {key} =")),
            "{key}: {template}"
        );
    }
}

#[test]
fn config_show_names_a_server_that_is_set_and_why_it_is_refused() {
    let mut env = Env::new();
    env.config("server = \"https://cases.example\"\ntoken-file = \"/t\"\n");
    let out = env.run(["config", "show"]);
    assert_eq!(out.code, 0, "{out:?}");
    let keys: Vec<_> = out
        .stdout
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert!(
        keys.contains(&"server") && keys.contains(&"token-file"),
        "{out:?}"
    );
    assert!(!keys.contains(&"default-store"), "{out:?}");
    assert!(
        out.stderr.contains("the config file's server")
            && out.stderr.contains("built without remote stores"),
        "{out:?}"
    );

    // A path wins over it, and says so.
    let store = env.path("mine.db");
    env.set("CASES_STORE", store.to_str().unwrap());
    let out = env.run(["config", "show"]);
    assert!(
        out.stdout.ends_with(&format!(
            "\nThe store is the file {}, which wins over the server https://cases.example.\n",
            store.display()
        )),
        "{out:?}"
    );
}
