//! `cases config`: where the config file is, what it sets, and a template
//! to start one (SV-01).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test panics to fail; clippy exempts #[test] functions but not the helpers here"
)]

mod common;

use common::{Env, write_file};

#[test]
fn config_path_names_the_file_and_whether_it_is_there() {
    let mut env = Env::new();
    let default = env.path("config").join("cases").join("config.toml");
    let out = env.run(["config", "path"]);
    assert_eq!(
        (out.code, out.stdout.as_str()),
        (0, format!("{} (not found)\n", default.display()).as_str()),
        "{out:?}"
    );

    env.config("");
    assert_eq!(
        env.run(["config", "path"]).stdout,
        format!("{} (exists)\n", default.display())
    );

    // --config and CASES_CONFIG name it instead, there or not.
    let mine = env.path("mine.toml");
    write_file(&mine, "");
    let mine = mine.to_str().unwrap();
    assert_eq!(
        env.run(["--config", mine, "config", "path"]).stdout,
        format!("{mine} (exists)\n")
    );
    env.set("CASES_CONFIG", mine);
    assert_eq!(
        env.run(["config", "path"]).stdout,
        format!("{mine} (exists)\n")
    );
    let none = env.path("none.toml");
    let out = env.run(["--config", none.to_str().unwrap(), "config", "path"]);
    assert_eq!(out.stdout, format!("{} (not found)\n", none.display()));
    assert_eq!(out.code, 0);
}

#[test]
fn a_config_file_that_cannot_be_used_is_still_reported() {
    let env = Env::new();
    let path = env.config("stor = \"x\"\n");

    let out = env.run(["config", "path"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(out.stdout, format!("{} (exists)\n", path.display()));
    assert!(
        out.stderr
            .starts_with("warning: this file cannot be used: config file "),
        "{out:?}"
    );
    assert!(out.stderr.contains("unknown key \"stor\""), "{out:?}");

    // show prints the problem, and the file as it is (SV-01).
    let out = env.run(["config", "show"]);
    assert_eq!(out.code, 1, "{out:?}");
    assert_eq!(
        out.stdout,
        format!("config: {} (exists)\n\nstor = \"x\"\n", path.display())
    );
    assert!(out.stderr.contains("unknown key \"stor\""), "{out:?}");

    // init refuses to replace it without --force, and replaces it with it.
    let out = env.run(["config", "init"]);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(out.stderr.contains("already exists"), "{out:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "stor = \"x\"\n");
    let out = env.run(["config", "init", "-f"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("# cases configuration\n")
    );
    assert_eq!(env.run(["config", "show"]).code, 0);

    // A directory at the path cannot be read, and is not replaced either.
    let env = Env::new();
    let path = env.path("config").join("cases").join("config.toml");
    std::fs::create_dir_all(&path).unwrap();
    assert!(env.run(["config", "path"]).stdout.ends_with("(exists)\n"));
    let out = env.run(["config", "init"]);
    assert!(out.stderr.contains("already exists"), "{out:?}");
    assert!(path.is_dir());
}

#[test]
fn config_show_prints_each_default_and_where_it_came_from() {
    let mut env = Env::new();
    let store = env.path("mine.db");
    let path = env.config(&format!(
        "store = {:?}\nname = \"Ryan\"\n",
        store.to_str().unwrap()
    ));
    let out = env.run(["config", "show"]);
    assert_eq!(out.code, 0, "{out:?}");
    let store = store.display().to_string();
    let width = store.len();
    let line =
        |key: &str, value: &str, source: &str| format!("  {key:20}  {value:width$}  {source}\n");
    // A build without remote stores, as a release is, leaves their keys out.
    let hosted = ["server", "default-store", "token-file"];
    let lines: String = [
        line("store", &store, "config"),
        line("forward", "", "default"),
        line("forward-token-file", "", "default"),
        line("server", "", "default"),
        line("default-store", "", "default"),
        line("token-file", "", "default"),
        line("listen", "127.0.0.1:7337", "default"),
        line("no-open", "false", "default"),
        line("allow-hosts", "", "default"),
        line("tailscale-logins", "", "default"),
        line("store-tokens-file", "", "default"),
        line("name", "Ryan", "config"),
        line("prune-age", "720h", "default"),
        line("briefing-close-after", "7d", "default"),
        line("mood", "eager", "default"),
        line("tui-stats", "auto", "default"),
    ]
    .into_iter()
    .filter(|line| {
        cfg!(feature = "remote") || !hosted.contains(&line.split_whitespace().next().unwrap())
    })
    .collect();
    assert_eq!(
        out.stdout,
        format!(
            "config: {} (exists)\nThese apply when no flag overrides them.\n\n{lines}",
            path.display(),
        )
    );

    // The environment beats the file, and a leading ~ is expanded.
    env.set("CASES_STORE", "~/env.db");
    let out = env.run(["config", "show"]).stdout;
    let home = env.path("home").join("env.db");
    assert!(
        out.contains(&format!("  store                 {}", home.display())),
        "{out}"
    );
    assert!(out.lines().nth(3).unwrap().ends_with("  env"), "{out}");
}

#[test]
fn config_show_says_whether_the_forward_or_the_store_wins() {
    let mut env = Env::new();
    let store = env.path("mine.db");
    env.set("CASES_STORE", store.to_str().unwrap());
    let out = env.run(["config", "show"]).stdout;
    assert!(!out.contains("wins over"), "{out}");

    // $CASES_FORWARD comes before $CASES_STORE.
    env.set("CASES_FORWARD", "ssh://devbox");
    let out = env.run(["config", "show"]).stdout;
    assert!(
        out.ends_with(&format!(
            "\nThe store is forwarded to ssh://devbox, which wins over the store {}.\n",
            store.display()
        )),
        "{out}"
    );

    // $CASES_STORE comes before the config file's forward.
    env.unset("CASES_FORWARD");
    env.config("forward = \"ssh://devbox\"\n");
    let out = env.run(["config", "show"]).stdout;
    assert!(
        out.ends_with(&format!(
            "\nThe store is the file {}, which wins over the config file's forward \
             ssh://devbox.\n",
            store.display()
        )),
        "{out}"
    );

    // --store comes before them all.
    env.set("CASES_FORWARD", "ssh://devbox");
    let flag = env.path("flag.db");
    let out = env
        .run(["--store", flag.to_str().unwrap(), "config", "show"])
        .stdout;
    assert!(
        out.ends_with(&format!(
            "\nThe store is the file {}, which wins over $CASES_FORWARD ssh://devbox.\n",
            flag.display()
        )),
        "{out}"
    );

    // A forward alone is said too.
    env.unset("CASES_STORE");
    env.config("");
    let out = env.run(["config", "show"]).stdout;
    assert!(
        out.ends_with("\nThe store is forwarded to ssh://devbox.\n"),
        "{out}"
    );

    // A forward that is not one is warned of, not said to win.
    env.set("CASES_FORWARD", "devbox");
    let out = env.run(["config", "show"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert!(!out.stdout.contains("forwarded"), "{out:?}");
    assert!(out.stderr.contains("CASES_FORWARD"), "{out:?}");
    env.unset("CASES_FORWARD");

    // The config file's forward comes before its store.
    env.config(&format!(
        "forward = \"ssh://devbox\"\nstore = {:?}\n",
        store.to_str().unwrap()
    ));
    let out = env.run(["config", "show"]).stdout;
    assert!(
        out.ends_with(&format!(
            "\nThe store is forwarded to ssh://devbox, which wins over the store {}.\n",
            store.display()
        )),
        "{out}"
    );
}

#[test]
fn config_show_gives_the_store_under_the_data_home_by_default() {
    let mut env = Env::new();
    let out = env.run(["config", "show"]).stdout;
    let data = env.path("data").join("cases").join("cases.db");
    assert!(
        out.contains(&format!(
            "  store                 {}  default\n",
            data.display()
        )),
        "{out}"
    );

    env.unset("XDG_DATA_HOME");
    let out = env.run(["config", "show"]).stdout;
    let home = env.path("home").join(".local/share/cases/cases.db");
    assert!(out.contains(&home.display().to_string()), "{out}");

    // With nowhere to put a store, config still runs, and the store is
    // blank.
    env.unset("HOME");
    let out = env.run(["config", "show"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains("  store                 "), "{out:?}");
}

#[test]
fn config_init_writes_a_template_and_refuses_to_overwrite_unless_forced() {
    let env = Env::new();
    let path = env.path("config").join("cases").join("config.toml");
    let out = env.run(["config", "init"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        out.stdout,
        format!("Wrote config template to {}\n", path.display())
    );
    let template = std::fs::read_to_string(&path).unwrap();
    assert!(
        template.starts_with("# cases configuration\n"),
        "{template}"
    );

    let out = env.run(["config", "init"]);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(out.stderr.contains("--force"), "{out:?}");

    write_file(&path, "store = \"/x\"\n");
    for flag in ["--force", "-f"] {
        assert_eq!(env.run(["config", "init", flag]).code, 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), template);
        write_file(&path, "store = \"/x\"\n");
    }

    // The template sets nothing: every value is the default.
    env.run(["config", "init", "--force"]);
    let out = env.run(["config", "show"]);
    assert_eq!(out.code, 0, "{out:?}");
    // A build without remote stores has 3 keys fewer.
    let keys = if cfg!(feature = "remote") { 16 } else { 13 };
    assert_eq!(out.stdout.matches("  default\n").count(), keys, "{out:?}");
}

#[test]
fn config_needs_a_subcommand() {
    let env = Env::new();
    let out = env.run(["config"]);
    assert_eq!(out.code, 1, "{out:?}");
}

#[test]
fn config_show_reads_the_store_as_the_commands_do() {
    let env = Env::new();
    let data = env.path("data").join("cases").join("cases.db");
    env.config("store = \"  \"\n");
    let out = env.run(["config", "show"]).stdout;
    assert!(
        out.contains(&format!(
            "  store                 {}  default\n",
            data.display()
        )),
        "{out}"
    );
    env.config("store = \" ~/x.db \"\n");
    let out = env.run(["config", "show"]).stdout;
    let home = env.path("home").join("x.db");
    assert!(
        out.contains(&format!(
            "  store                 {}  config\n",
            home.display()
        )),
        "{out}"
    );
}

/// Without `$XDG_CONFIG_HOME`, the config file is `~/.config/cases/config.toml`
/// (SV-01).
#[test]
fn the_config_file_falls_back_to_the_home_config_directory() {
    let mut env = Env::new();
    env.unset("XDG_CONFIG_HOME");
    let store = env.path("from-home-config.db");
    common::write_file(
        &env.path("home").join(".config/cases/config.toml"),
        &format!("store = {:?}\n", store.to_str().unwrap()),
    );
    let out = env.run([
        "open",
        "--kind",
        "fyi",
        "--urgency",
        "today",
        "--title",
        "Home",
    ]);
    assert_eq!(out.code, 0, "{out:?}");
    assert!(
        store.exists(),
        "the case is not in the store the file names"
    );
}

/// A `tui-stats` that cases tui would refuse is warned of by config show,
/// which still shows the rest (TU-13).
#[test]
fn config_show_warns_of_a_tui_stats_that_is_not_one() {
    let env = Env::new();
    env.config("tui-stats = \"on\"\n");
    let out = env.run(["config", "show"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert!(out.stdout.contains("  tui-stats "), "{out:?}");
    assert_eq!(
        out.stderr,
        "warning: the config file's tui-stats: \"on\" is not auto, text or off\n"
    );
    env.config("tui-stats = \"text\"\n");
    assert_eq!(env.run(["config", "show"]).stderr, "");
}

/// The forward's token file is shown as the store is: from the environment
/// before the file, with a leading ~ expanded.
#[test]
fn config_show_gives_the_forward_token_file_and_where_it_came_from() {
    let mut env = Env::new();
    env.config("forward-token-file = \"~/forward.token\"\n");
    let out = env.run(["config", "show"]);
    assert_eq!(out.code, 0, "{out:?}");
    let file = env.path("home").join("forward.token");
    assert_eq!(
        row(&out.stdout, "forward-token-file"),
        format!("{} config", file.display())
    );

    let file = env.path("env.token");
    env.set("CASES_FORWARD_TOKEN_FILE", file.to_str().unwrap());
    let out = env.run(["config", "show"]);
    assert_eq!(
        row(&out.stdout, "forward-token-file"),
        format!("{} env", file.display())
    );
}

/// The forward is shown with where it came from, the environment before the
/// file, and as nothing when neither sets it.
#[test]
fn config_show_gives_the_forward_and_where_it_came_from() {
    let mut env = Env::new();
    let forward = |env: &Env| row(&env.run(["config", "show"]).stdout, "forward");
    assert_eq!(forward(&env), "default");
    env.config("forward = \"ssh://devbox\"\n");
    assert_eq!(forward(&env), "ssh://devbox config");
    env.set("CASES_FORWARD", "ssh://laptop");
    assert_eq!(forward(&env), "ssh://laptop env");
}

/// The value and source `config show` gives `key`, as one line with single
/// spaces.
fn row(stdout: &str, key: &str) -> String {
    stdout
        .lines()
        .find(|line| line.split_whitespace().next() == Some(key))
        .unwrap_or_else(|| panic!("no {key} in {stdout}"))
        .split_whitespace()
        .skip(1)
        .collect::<Vec<_>>()
        .join(" ")
}

/// With a server set, a store that is not a path is a store in the account,
/// shown as it is given; no store is the account's default; and a path is
/// still a path (ST-11). A build without remote stores refuses a server, so
/// this is the remote build's alone.
#[test]
#[cfg(feature = "remote")]
fn config_show_gives_a_store_in_the_account_with_a_server_set() {
    let mut env = Env::new();
    env.set("CASES_SERVER", "https://cases.example");
    let store = |env: &Env| {
        let out = env.run(["config", "show"]);
        assert_eq!(out.code, 0, "{out:?}");
        assert_eq!(out.stderr, "", "{out:?}");
        row(&out.stdout, "store")
    };
    env.config("store = \" work \"\n");
    assert_eq!(store(&env), "work config");
    env.config("");
    assert_eq!(store(&env), "the account's default default");
    env.set("CASES_STORE", "~/mine.db");
    let path = env.path("home").join("mine.db");
    assert_eq!(store(&env), format!("{} env", path.display()));
}

/// With no config file named and neither `$XDG_CONFIG_HOME` nor `$HOME`
/// set, there is no file to show, print or write, and each says why.
#[test]
fn config_with_nowhere_for_the_file_says_so() {
    let mut env = Env::new();
    env.unset("XDG_CONFIG_HOME");
    env.unset("HOME");
    for command in ["path", "show", "init"] {
        let out = env.run(["config", command]);
        assert_eq!(out.code, 1, "{command}: {out:?}");
        assert_eq!(out.stdout, "", "{command}: {out:?}");
        assert!(
            out.stderr
                .contains("neither $XDG_CONFIG_HOME nor $HOME is set to an absolute path"),
            "{command}: {out:?}"
        );
    }
}

/// A directory at the file's path cannot be read: show names it and gives
/// the error, with no text of the file.
#[test]
fn config_show_of_a_directory_gives_the_error_alone() {
    let env = Env::new();
    let path = env.path("config").join("cases").join("config.toml");
    std::fs::create_dir_all(&path).unwrap();
    let out = env.run(["config", "show"]);
    assert_eq!(out.code, 1, "{out:?}");
    assert_eq!(out.stdout, format!("config: {} (exists)\n", path.display()));
    assert!(out.stderr.contains(&path.display().to_string()), "{out:?}");
}

/// A config file named by a bare file name is written in the working
/// directory, with no directory to make.
#[test]
fn config_init_writes_a_bare_file_name_where_it_runs() {
    let env = Env::new();
    let out = env.run(["--config", "bare.toml", "config", "init"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        (out.stdout.as_str(), out.stderr.as_str()),
        ("Wrote config template to bare.toml\n", ""),
        "{out:?}"
    );
    let template = std::fs::read_to_string(env.path("bare.toml")).unwrap();
    assert!(
        template.starts_with("# cases configuration\n"),
        "{template}"
    );
}

/// init names the directory it cannot make, and the file it cannot write.
#[test]
fn config_init_names_what_it_cannot_write() {
    let env = Env::new();
    let blocker = env.path("blocker");
    write_file(&blocker, "");
    let path = blocker.join("config.toml");
    let out = env.run(["--config", path.to_str().unwrap(), "config", "init"]);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(
        out.stderr.contains(&format!("{}: ", blocker.display())),
        "{out:?}"
    );

    let dir = env.path("config").join("cases").join("config.toml");
    std::fs::create_dir_all(&dir).unwrap();
    let out = env.run(["config", "init", "--force"]);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(
        out.stderr.contains(&format!("{}: ", dir.display())),
        "{out:?}"
    );
    assert!(dir.is_dir());
}

/// A relative `$XDG_CONFIG_HOME` or `$XDG_DATA_HOME` counts as unset, as
/// the XDG Base Directory spec says: the config file and the default store
/// are under `$HOME`, wherever cases runs from.
#[test]
fn a_relative_xdg_directory_is_ignored() {
    let mut env = Env::new();
    env.set("XDG_CONFIG_HOME", "rel-config");
    env.set("XDG_DATA_HOME", "rel-data");
    let home = env.path("home");
    let out = env.run(["config", "path"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        out.stdout,
        format!(
            "{} (not found)\n",
            home.join(".config/cases/config.toml").display()
        )
    );
    let out = env.run(["config", "show"]);
    assert_eq!(out.code, 0, "{out:?}");
    let store = home.join(".local/share/cases/cases.db");
    assert!(
        out.stdout.contains(&format!(
            "  store                 {}  default\n",
            store.display()
        )),
        "{out:?}"
    );
}

/// A relative `$HOME` counts as unset too: with no absolute
/// `$XDG_CONFIG_HOME` either, there is no config file to find.
#[test]
fn a_relative_home_is_ignored() {
    let mut env = Env::new();
    env.unset("XDG_CONFIG_HOME");
    env.set("HOME", "rel-home");
    let out = env.run(["config", "path"]);
    assert_eq!(out.code, 1, "{out:?}");
    assert!(
        out.stderr
            .contains("neither $XDG_CONFIG_HOME nor $HOME is set to an absolute path"),
        "{out:?}"
    );
}
