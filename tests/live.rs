//! Not part of the normal run: `cargo test --test live -- --ignored --nocapture` prints what
//! the app would see on this machine. Reads only; its own state goes to a temporary folder.
mod common;
use claude_profiller::core::desktop_locator::{Roots, find_install, find_main_data_dir};
use claude_profiller::core::process_monitor::{list_code_sessions, list_desktop_processes};
use claude_profiller::core::time::now_ms;
use claude_profiller::core::transfer::{carry::Arrival, limits::*, moved::moved, ops::*, package, store::TransferStore, transcripts::Role};
use std::time::Instant;

#[test]
#[ignore = "bu makinedeki gerçek verileri okur"]
fn diagnostic() {
    println!("kurulum: {:?}", find_install());
    let main = find_main_data_dir(&Roots::real().unwrap()).unwrap();
    println!("ana klasör: {}", main.display());
    for p in list_desktop_processes().unwrap() {
        println!("pencere: {:?}", p.dir);
    }
    let projects_root = std::env::home_dir().unwrap().join(".claude").join("projects");
    let t = common::TempDir::new();
    let store = TransferStore::open(&t.0);
    let mut ops = TransferOps::new(TransferPaths { sessions_root: main.join("claude-code-sessions"), projects_root: projects_root.clone() });
    let short = |s: &str| s.chars().take(8).collect::<String>();
    for round in 1..=2 {
        let start = Instant::now();
        let snap = ops.snapshot(&store);
        let st: Vec<_> = snap.contexts.iter().map(|c| ops.status(c)).collect();
        println!("tur {round}: {} bağlam, {:?}", snap.contexts.len(), start.elapsed());
        if round == 2 {
            for a in &snap.accounts {
                println!("hesap {} {} kayıt, tanınmayan {}", short(&a.id), a.records().count(), a.records().filter(|r| !r.known).count());
            }
            for (c, s) in snap.contexts.iter().zip(&st).filter(|(c, _)| c.records.len() > 1) {
                println!("bağlam {}", short(&c.id));
                for r in &s.records {
                    println!("   {} {:?} yeni {} fazla {} bırakılan {}{}", short(&r.account_id), r.status, r.behind_count, r.extra_count, r.left_count, if r.key == s.leader_key { "  <- en güncel" } else { "" });
                }
            }
            let ids: Vec<String> = snap.contexts.iter().map(|c| c.id.clone()).chain(ops.orphans(&snap).into_iter().map(|o| o.id)).collect();
            let (mut slowest, mut empty, mut failed, mut tagged) = (std::time::Duration::ZERO, 0, 0, 0);
            for id in &ids {
                let start = Instant::now();
                match ops.read(&store, id, "", "", None) {
                    Ok(c) => {
                        empty += c.entries.is_empty() as u32;
                        tagged += c.entries.iter().filter(|e| e.role == Role::User && e.text.starts_with('<')).count();
                    }
                    Err(_) => failed += 1,
                }
                slowest = slowest.max(start.elapsed());
            }
            println!("içi okunan {}: en yavaşı {slowest:?}, boş {empty}, okunamayan {failed}, etiketle başlayan mesaj {tagged}", ids.len());
            for q in ["dosya", "sipariş ekranı", "bulunmayacak birşey"] {
                let start = Instant::now();
                let n = ops.search(&store, q, false).len();
                println!("arama {n} konuşma, {:?}", start.elapsed());
            }
            println!("yeri değişmiş klasör: {:?}", moved(&snap).iter().map(|m| (m.titles.len(), m.accounts.len(), m.guess.is_some())).collect::<Vec<_>>());
            // Packed into the temporary folder and opened again, one at a time.
            let (file, mut slowest, mut largest, mut failed) = (t.at("oturum.twinpane"), std::time::Duration::ZERO, 0, 0);
            for id in &ids {
                let start = Instant::now();
                let there = ops.export(&store, id, "", "", &file).and_then(|_| ops.inspect(&store, &file));
                let whole = package::load(&file, true);
                match (there, whole) {
                    (Ok(i), Ok(p)) if i.arrival == Arrival::Known && !p.transcript.is_empty() => {}
                    (i, p) => {
                        failed += 1;
                        println!("   taşınamadı {}: {:?} {:?}", short(id), i.map(|i| i.arrival), p.err());
                    }
                }
                largest = largest.max(std::fs::metadata(&file).map_or(0, |m| m.len()));
                slowest = slowest.max(start.elapsed());
            }
            println!("dosyaya konup açılan {}: en yavaşı {slowest:?}, en büyüğü {} MB, olmayan {failed}", ids.len(), largest >> 20);
            let start = Instant::now();
            let o = ops.orphans(&snap);
            println!("listede olmayan {} konuşma, {:?}", o.len(), start.elapsed());
            for o in &o {
                println!("   {} {} mesaj, bağlı {} sahibi {}", short(&o.id), o.message_count, o.related.len(), short(&o.owner));
            }
            let start = Instant::now();
            let ev = LimitScanner::default().scan(&projects_root, now_ms());
            let m = attribute_limits(&ev, &[], &session_refs(&snap.accounts), now_ms());
            println!("{} limit olayı, dolu hesap {}, {:?}", ev.len(), m.len(), start.elapsed());
        }
    }
    println!("açık konuşma: {}", list_code_sessions().len());
}
