//! Which accounts can't be written right now: any open Desktop window (main, profile or
//! unlisted) keeps rewriting its own account's records.
use super::io::{Code, Res, err};

#[derive(Clone, Debug, PartialEq)]
pub struct OpenWindow {
    /// Shown in the reason, e.g. "Ana pencere".
    pub name: String,
    /// Empty = not known (e.g. still on the sign-in screen).
    pub account_id: String,
}

/// Reason writing `account_id` is unsafe, or None.
pub fn account_lock(open: &[OpenWindow], account_id: &str) -> Option<String> {
    if let Some(w) = open.iter().find(|w| w.account_id.is_empty()) {
        return Some(format!(
            "“{}” penceresi açık ama hangi hesapla açık olduğu anlaşılamadı; güvenlik için aktarma kapalı. O pencereyi kapatıp tekrar dene.",
            w.name
        ));
    }
    open.iter().find(|w| w.account_id == account_id).map(|w| {
        format!(
            "Bu hesap “{}” penceresinde açık ve kayıtlarını o pencere yazıyor. O pencereyi tamamen kapat (tepsideki simgesinden Quit) ya da o pencerede başka bir hesaba geç.",
            w.name
        )
    })
}

/// Called right before a write, with the account about to be written.
pub type Guard<'a> = dyn Fn(&str) -> Res<()> + 'a;

pub fn guard(open: Vec<OpenWindow>) -> impl Fn(&str) -> Res<()> {
    move |account| match account_lock(&open, account) {
        Some(reason) => err(Code::DesktopLocked, reason),
        None => Ok(()),
    }
}
