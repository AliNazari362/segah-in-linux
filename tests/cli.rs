//! Runs the built binary. None of these need a display server or network.

use std::path::PathBuf;
use std::process::{Command, Output};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("segah-cli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The binary with every user directory redirected into `home`.
fn segah(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_segah"))
        .args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("SEGAH_SOCKET", home.join("segah.sock"))
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("segah runs")
}

#[test]
fn help_and_version() {
    let home = scratch("help");
    assert!(segah(&home, &["--help"]).status.success());
    let version = segah(&home, &["--version"]);
    assert!(String::from_utf8_lossy(&version.stdout).starts_with("segah "));
}

#[test]
fn bad_arguments_exit_with_usage_error() {
    let home = scratch("usage");
    let out = segah(&home, &["--autostart", "maybe"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!home.join("config/autostart/segah.desktop").exists());
}

#[test]
fn autostart_round_trip() {
    let home = scratch("autostart");
    let entry = home.join("config/autostart/segah.desktop");
    assert!(segah(&home, &["--autostart", "on"]).status.success());
    assert!(std::fs::read_to_string(&entry).unwrap().contains("Exec="));
    assert_eq!(segah(&home, &["--autostart"]).stdout, b"on\n");
    assert!(segah(&home, &["--autostart", "off"]).status.success());
    assert!(!entry.exists());
    assert_eq!(segah(&home, &["--autostart"]).stdout, b"off\n");
}

#[test]
fn renders_every_sample_to_png() {
    let home = scratch("render");
    let out = home.join("card.png");
    let out = out.to_str().unwrap();
    for sample in ["default", "holiday", "offline", "many"] {
        let result = segah(&home, &["--render-popover", out, "--sample", sample]);
        assert!(result.status.success(), "{sample}");
        assert!(std::fs::read(out).unwrap().starts_with(b"\x89PNG"));
    }
    assert!(segah(&home, &["--render-about", out, "--scale", "2"])
        .status
        .success());
}

#[test]
fn hide_and_exit_without_a_daemon_are_harmless() {
    let home = scratch("idle");
    assert!(segah(&home, &["--hide"]).status.success());
    assert!(segah(&home, &["--exit"]).status.success());
}
