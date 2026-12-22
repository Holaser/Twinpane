//! Finding conversations by their words, and sessions whose folder was moved.
mod common;
use claude_profiller::core::transfer::io::{Code, random_uuid};
use claude_profiller::core::transfer::moved::moved;
use claude_profiller::core::transfer::recover::encode_cwd;
use claude_profiller::core::transfer::search::find;
use common::*;

#[test]
fn words_are_found_whatever_their_case_or_turkish_letters() {
    let at = |t: &str, q: &str| find(t, q).into_iter().map(|r| t[r].to_string()).collect::<Vec<_>>();
    assert_eq!(at("SİPARİŞ ekranı, sipariş", "siparis"), ["SİPARİŞ", "sipariş"]);
    assert_eq!(at("ILIK ığdır", "ılık IĞDIR"), ["ILIK", "ığdır"]);
    assert_eq!(at("yalnızca biri", "yalnızca ikisi"), [""; 0]);
    assert_eq!(at("siparişler", "sipariş parişler"), ["siparişler"], "overlapping places become one");
    assert_eq!(at("aaa", "aa"), ["aa"]);
    assert!(at("bir şey", "  ").is_empty() && at("", "a").is_empty());
}

#[test]
fn a_search_finds_listed_and_lost_conversations_and_the_place_in_them() {
    let mut fx = Fixture::new();
    let (id, lost, other) = (random_uuid(), random_uuid(), random_uuid());
    let mut talk: Vec<Msg> = (0..60).map(|i| msg(if i % 2 == 0 { "user" } else { "assistant" }, &format!("ileti {i}"), 1000 + i * 1000)).collect();
    talk[30].text = "<system-reminder>gizli kelime</system-reminder>Kargo ücreti neden yanlış?".into();
    talk[11].text = "Kargo ücreti tablodan geliyor.".into();
    fx.record(A, ORG_1, json!({"cliSessionId": id, "title": "Ödeme sayfası", "lastActivityAt": 60_000}));
    fx.record(B, ORG_1, json!({"cliSessionId": id, "title": "Ödeme sayfası", "lastActivityAt": 60_000}));
    fx.transcript(&id, &talk);
    fx.transcript(&lost, &[msg("user", "kargo firması", 90_000), msg("assistant", "tamam", 91_000)]);
    fx.record(A, ORG_1, json!({"cliSessionId": other, "title": "Başka iş"}));
    fx.transcript(&other, &[msg("user", "ilgisiz", 5000)]);

    let hits = fx.ops.search(&fx.store, "kargo", false);
    assert_eq!(hits.iter().map(|h| h.context.as_str()).collect::<Vec<_>>(), [lost.as_str(), id.as_str()], "newest first");
    assert!(hits[0].accounts.is_empty());
    assert_eq!((hits[1].count, hits[1].message.as_str(), hits[1].excerpt.as_str()), (2, talk[30].uuid.as_str(), "Kargo ücreti neden yanlış?"));
    assert_eq!(hits[1].accounts.len(), 2);
    assert!(fx.ops.search(&fx.store, "gizli kelime", false).is_empty(), "not something the user wrote");
    let by_title = fx.ops.search(&fx.store, "ODEME", false);
    assert_eq!((by_title.len(), by_title[0].message.as_str(), by_title[0].count), (1, "", 0));
    // What was added since the last search is found too.
    talk.push(msg("user", "yepyeni", 70_000));
    fx.transcript(&id, &talk);
    assert_eq!(fx.ops.search(&fx.store, "yepyeni", false).len(), 1);

    let h = &hits[1];
    let c = fx.ops.read(&fx.store, &h.context, "", &h.record, Some((&h.message, "kargo"))).unwrap();
    assert_eq!(c.entries[c.focus.unwrap()].text, "Kargo ücreti neden yanlış?");
    assert_eq!((c.entries.len(), c.gaps), (17, vec![(0, 24), (17, 20)]));
}

#[test]
fn the_found_words_are_shown_even_far_down_a_long_message() {
    let mut fx = Fixture::new();
    let id = random_uuid();
    fx.record(A, ORG_1, json!({"cliSessionId": id, "lastActivityAt": 9000}));
    let long = format!("{}\naradığım şey burada\n{}", "dolgu satırı\n".repeat(400), "son\n".repeat(400));
    // An answer in steps: the found one stays although a later one follows it.
    let talk = [msg("user", "soru", 1000), msg("assistant", &long, 2000), msg("assistant", "özet", 3000)];
    fx.transcript(&id, &talk);
    let h = fx.ops.search(&fx.store, "aradığım", false).remove(0);
    assert!(h.excerpt.contains("aradığım şey burada") && h.excerpt.starts_with('…'), "{}", h.excerpt);
    let c = fx.ops.read(&fx.store, &h.context, "", &h.record, Some((&h.message, "aradığım"))).unwrap();
    assert_eq!((c.entries.len(), c.focus), (3, Some(1)));
    assert!(c.entries[1].text.contains("aradığım şey burada"));
}

#[test]
fn sessions_follow_their_project_to_its_new_folder() {
    let mut fx = Fixture::new();
    let projects = fx.t.at("Projeler");
    let path = |n: &str| projects.join(n).to_str().unwrap().to_string();
    for n in ["Yeni Mağaza", "duran"] {
        std::fs::create_dir_all(projects.join(n)).unwrap();
    }
    let (old, new) = (path("eski"), path("Yeni Mağaza"));
    let (id, prior) = (random_uuid(), random_uuid());
    let talk = [msg("user", "bir", 1000), msg("assistant", "iki", 2000)];
    let place = |fx: &Fixture, cwd: &str, id: &str| fx.paths.projects_root.join(encode_cwd(cwd)).join(format!("{id}.jsonl"));
    for x in [&id, &prior] {
        fx.transcript(x, &talk);
        let to = place(&fx, &old, x);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::rename(fx.transcript_file(x), &to).unwrap();
    }
    write_text(&place(&fx, &old, &id).with_extension("").join("subagents\\a.jsonl"), "{}");
    let a = fx.record(A, ORG_1, json!({"cliSessionId": id, "priorCliSessionIds": [prior], "cwd": old, "originCwd": old, "folderPlace": {"x": 1}, "title": "Mağaza"}));
    fx.record(B, ORG_1, json!({"cliSessionId": id, "cwd": old.to_uppercase(), "title": "Mağaza"}));
    fx.record(A, ORG_1, json!({"cliSessionId": random_uuid(), "cwd": path("duran")}));
    fx.record(A, ORG_1, json!({"cliSessionId": random_uuid(), "cwd": "Q:\\takılı olmayan sürücü"}));
    fx.record(A, ORG_1, json!({"cliSessionId": random_uuid(), "cwd": "\\\\sunucu-9d41\\yok"}));

    let m = moved(&fx.snapshot());
    assert_eq!(m.len(), 1);
    assert_eq!((m[0].titles.len(), m[0].accounts.len(), m[0].guess.clone()), (1, 2, None));
    std::fs::create_dir_all(fx.t.at("Başka yer\\eski")).unwrap();
    std::fs::create_dir_all(fx.t.at("Başka yer\\x")).unwrap();
    fx.record(A, ORG_1, json!({"cliSessionId": random_uuid(), "cwd": fx.t.at("Başka yer\\x")}));
    assert_eq!(moved(&fx.snapshot())[0].guess.as_deref(), fx.t.at("Başka yer\\eski").to_str());

    let both = [A.to_string(), B.to_string()];
    let e = fx.ops.resettle(&mut fx.store, &old, &path("yok"), &both, &open).unwrap_err();
    assert_eq!(e.code, Code::BadRequest);
    let r = fx.ops.resettle(&mut fx.store, &old, &new, &both, &lock(B)).unwrap();
    assert_eq!((r.changed, r.locked), (1, vec![B.to_string()]));
    let rec: Json = serde_json::from_slice(&std::fs::read(&a.file).unwrap()).unwrap();
    assert_eq!((rec["cwd"].as_str(), rec["originCwd"].as_str(), rec.get("folderPlace")), (Some(new.as_str()), Some(new.as_str()), None));
    for x in [&id, &prior] {
        assert_eq!(std::fs::read(place(&fx, &new, x)).unwrap(), std::fs::read(place(&fx, &old, x)).unwrap());
    }
    assert!(place(&fx, &new, &id).with_extension("").join("subagents\\a.jsonl").is_file());
    assert_eq!(moved(&fx.snapshot())[0].accounts, [B]);

    // It went on in the new place before the other account got its turn.
    let longer = std::fs::read_to_string(place(&fx, &new, &id)).unwrap() + "{}\n";
    write_text(&place(&fx, &new, &id), &longer);
    fx.ops.resettle(&mut fx.store, &old, &new, &[B.to_string()], &open).unwrap();
    assert_eq!(std::fs::read_to_string(place(&fx, &new, &id)).unwrap(), longer);
    assert!(moved(&fx.snapshot()).is_empty());
    fx.undo().unwrap();
    assert_eq!(moved(&fx.snapshot())[0].accounts, [B]);
}
