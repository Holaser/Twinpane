//! Command lines, paths, junctions, locating Desktop, the settings file.
mod common;
use claude_profiller::core::cmdline::*;
use claude_profiller::core::desktop_locator::{Roots, account_of, find_main_data_dir};
use claude_profiller::core::fs_link::*;
use claude_profiller::core::launcher::data_dir_arg;
use claude_profiller::core::paths::{is_within, same_path};
use claude_profiller::core::profile_store::{Profile, ProfileStore};
use common::*;
use std::path::Path;

#[test]
fn user_data_dir_in_every_quoting_style() {
    let dir = |c: &str| user_data_dir_arg(c).map(|p| p.to_string_lossy().into_owned());
    let spaced = Some("C:\\a b\\c".to_string());
    assert_eq!(dir(r#""C:\x\claude.exe" --user-data-dir="C:\a b\c" --flag"#), spaced);
    assert_eq!(dir(r#""C:\x\claude.exe" "--user-data-dir=C:\a b\c" --flag"#), spaced);
    assert_eq!(dir(r"claude.exe --type=renderer --user-data-dir=C:\ab --x"), Some("C:\\ab".into()));
    assert_eq!(dir(r"claude.exe --USER-DATA-DIR=C:\ab"), Some("C:\\ab".into()));
    assert_eq!(dir(r#""C:\x\claude.exe" --type=gpu-process"#), None);
    assert_eq!(dir(r"claude.exe claude://x?--user-data-dir=C:\sahte"), None);
}

#[test]
fn only_desktops_own_exe_counts_not_the_bundled_cli() {
    assert!(is_desktop_exe(r"C:\Program Files\WindowsApps\Claude_5.1.0.0_x64__abc\app\claude.exe"));
    assert!(is_desktop_exe(r"C:\Users\x\AppData\Local\AnthropicClaude\app-0.9.1\claude.exe"));
    assert!(!is_desktop_exe(r"C:\Users\x\AppData\Roaming\Claude\claude-code\2.1.308\c17a\claude.exe"));
    assert!(!is_desktop_exe(r"C:\Users\x\.local\bin\claude.exe"));
    assert!(!is_desktop_exe(""));
}

#[test]
fn desktops_code_cli_its_data_folder_and_the_resumed_conversation() {
    let profile = r"C:\Users\a b\AppData\Local\Claude-Ikinci";
    assert_eq!(cli_data_dir(&format!(r"{profile}\claude-code\2.1.321\d0e23af87588\claude.exe")).as_deref(), Some(Path::new(profile)));
    assert_eq!(cli_data_dir(r"C:\Program Files\WindowsApps\Claude_5.1_x64__p\app\claude.exe"), None);
    assert_eq!(cli_data_dir(r"C:\tools\claude.exe"), None);
    let id = "dddddddd-0000-4000-8000-000000000004";
    assert_eq!(resume_arg(&format!("claude.exe --output-format stream-json --resume={id} --x")).as_deref(), Some(id));
    assert_eq!(resume_arg(&format!("claude.exe --resume {id}")).as_deref(), Some(id));
    assert_eq!(resume_arg("claude.exe --output-format stream-json --model=x"), None);
    assert_eq!(resume_arg(&format!("claude.exe --resume-session-at={id}")), None);
}

#[test]
fn paths_compare_case_insensitively_and_ignore_trailing_separators() {
    let same = |a: &str, b: &str| same_path(Path::new(a), Path::new(b));
    assert!(same(r"C:\Foo\Bar\", r"c:\foo\bar"));
    assert!(same(r"C:\Foo\.\Bar", r"C:\Foo\Bar"));
    assert!(same(r"C:\Foo\x\..\Bar", r"C:\Foo\Bar"));
    assert!(!same(r"C:\Foo\Bar", r"C:\Foo\Baz"));
    let within = |a: &str, b: &str| is_within(Path::new(a), Path::new(b));
    assert!(within(r"C:\Foo\Bar", r"c:\foo"));
    assert!(!within(r"C:\FooBar", r"C:\Foo"));
    assert!(!within(r"C:\Foo\..\Bar", r"C:\Foo"));
}

#[test]
fn a_data_folder_cannot_smuggle_extra_arguments() {
    assert!(data_dir_arg(Path::new(r"C:\a b\c")).unwrap().contains(r"C:\a b\c"));
    assert!(data_dir_arg(Path::new("C:\\a\" --inspect=\"x")).is_err());
}

#[test]
fn junction_is_created_read_back_and_removed_as_a_link() {
    let t = TempDir::new();
    write_text(&t.at("target\\a.json"), "{}");
    create_junction(&t.at("link"), &t.at("target")).unwrap();
    assert!(t.at("link\\a.json").exists());
    assert!(same_path(&junction_target(&t.at("link")).unwrap(), &t.at("target")));
    assert!(junction_target(&t.at("target")).is_none());
    remove_junction(&t.at("link")).unwrap();
    assert!(!t.at("link").exists());
    assert!(t.at("target\\a.json").exists());
    assert!(remove_junction(&t.at("target")).is_err());
}

#[test]
fn deleting_a_tree_never_reaches_through_a_junction() {
    let t = TempDir::new();
    write_text(&t.at("main\\sessions\\acc\\local_1.json"), "{}");
    write_text(&t.at("profile\\config.json"), "{}");
    write_text(&t.at("profile\\deep\\x\\y.txt"), "y");
    create_junction(&t.at("profile\\claude-code-sessions"), &t.at("main\\sessions")).unwrap();
    create_junction(&t.at("root-link"), &t.at("main")).unwrap();
    remove_tree_no_follow(&t.at("profile")).unwrap();
    remove_tree_no_follow(&t.at("root-link")).unwrap();
    assert!(!t.at("profile").exists() && !t.at("root-link").exists());
    assert!(t.at("main\\sessions\\acc\\local_1.json").exists());
    remove_tree_no_follow(&t.at("nope")).unwrap();
}

#[test]
fn atomic_write_replaces_content_and_leaves_no_temp_file() {
    let t = TempDir::new();
    // A leftover of Desktop's own temp file is not in the way, nor touched.
    write_text(&t.at("s.json.tmp"), "Desktop");
    write_file_atomic(&t.at("s.json"), b"1").unwrap();
    write_file_atomic(&t.at("s.json"), b"22").unwrap();
    assert_eq!(raw(&t.at("s.json")), "22");
    assert_eq!(raw(&t.at("s.json.tmp")), "Desktop");
    assert_eq!(std::fs::read_dir(&t.0).unwrap().count(), 2);
}

#[test]
fn newest_data_folder_layout_wins_and_abandoned_ones_are_skipped() {
    let t = TempDir::new();
    let r = Roots { local_app_data: t.at("local"), app_data: t.at("roam"), classic: false };
    assert!(find_main_data_dir(&r).is_none());
    let is = |r: &Roots, want: &str| assert!(same_path(&find_main_data_dir(r).unwrap(), &t.at(want)), "{want}");
    let found = |want: &str| is(&r, want);
    write_text(&t.at("roam\\Claude\\claude-code-sessions\\x"), "");
    found("roam\\Claude");
    let pkg = "local\\Packages\\Claude_abc\\LocalCache\\Roaming\\Claude";
    write_text(&t.at(pkg).join("claude-code-sessions\\x"), "");
    found(pkg);
    let d4 = "local\\Claude-Data\\claude_abc";
    write_text(&t.at(d4).join("claude-code-sessions\\x"), "");
    found(d4);
    write_text(&t.at(d4).join(".user-data-left.2026"), "");
    found(pkg);
    // The Store version is gone, its folders are not.
    is(&Roots { classic: true, ..r.clone() }, "roam\\Claude");
}

#[test]
fn a_user_folder_moved_behind_a_junction_is_not_a_redirection() {
    let t = TempDir::new();
    std::fs::create_dir_all(t.at("D")).unwrap();
    create_junction(&t.at("C"), &t.at("D")).unwrap();
    assert!(!claude_profiller::platform::container::is_redirected(&t.at("D")));
    assert!(!claude_profiller::platform::container::is_redirected(&t.at("C")));
    assert_eq!(std::fs::read_dir(t.at("D")).unwrap().count(), 0);
}

#[test]
fn account_is_read_from_config_json() {
    let t = TempDir::new();
    let of = |text: &str| {
        write_text(&t.at("config.json"), text);
        account_of(&t.0)
    };
    assert_eq!(account_of(&t.0), "");
    assert_eq!(of(r#"{"lastKnownAccountUuid":"acc-1","other":1}"#), "acc-1");
    assert_eq!(of("{bozuk"), "");
    assert_eq!(of(r#"{"lastKnownAccountUuid":"..\\..\\x"}"#), "");
    assert_eq!(of(r#"{"lastKnownAccountUuid":5}"#), "");
}

#[test]
fn profiles_and_account_names_survive_a_round_trip() {
    let t = TempDir::new();
    let (mut a, w) = ProfileStore::load(t.at("profiles.json"));
    assert!(w.is_none() && !a.existed());
    a.add(Profile { id: "ab12cd34".into(), name: "İş hesabı ç".into(), color: "#4F8EF7".into(), data_dir: t.at("p ğ"), created_at: 5 });
    a.set_account_name("acc-1", "Benim");
    a.save().unwrap();
    let (mut b, w) = ProfileStore::load(t.at("profiles.json"));
    assert!(w.is_none() && b.existed());
    assert_eq!(b.profiles(), a.profiles());
    assert!(b.find_by_dir(&t.at("P Ğ\\")).is_some());
    assert_eq!(b.account_name("acc-1"), "Benim");
    b.set_account_name("acc-1", "");
    assert_eq!(b.account_name("acc-1"), "");
}

#[test]
fn a_damaged_or_tampered_settings_file_is_set_aside() {
    for text in ["{bozuk", r#"{"profiles":[{"id":"..\\..\\x","dataDir":"C:\\x"}]}"#, r#"{"profiles":[{"id":"ab12cd34","dataDir":"göreli"}]}"#] {
        let t = TempDir::new();
        write_text(&t.at("profiles.json"), text);
        let (s, w) = ProfileStore::load(t.at("profiles.json"));
        assert!(w.is_some() && s.profiles().is_empty(), "{text}");
        let names: Vec<_> = std::fs::read_dir(&t.0).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        assert!(names.len() == 1 && names[0].starts_with("profiles.json.bozuk-"));
    }
}

#[test]
fn titles_are_one_plain_line() {
    use claude_profiller::core::text::clean;
    assert_eq!(clean(" a\nb\u{202E}gnp.exe\u{200B} ", 60), "a bgnp.exe");
    assert_eq!(clean("Çeviri işi 👩‍💻", 60), "Çeviri işi 👩‍💻");
    assert_eq!(clean(&"ş".repeat(500), 200).chars().count(), 200);
}
