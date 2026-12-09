//! System spellchecker, Windows only: the WinRT `Windows.Globalization`
//! spellcheck API (via the `windows` crate, whose full dependency closure is
//! in the project-local registry cache, so the build stays offline).
//!
//! The editor core stays Slint- and OS-free: this module is bench-host code
//! that turns document text into plain misspelled BYTE ranges, which the
//! view paints as wavy underlines and offers in the context menu.
//! See docs/faq.md Q2.
//!
//! Only visible prose is checked: ranges that intersect concealed
//! structural runs (markers, fences, table pipes…) or code/image constructs
//! are filtered out by the caller passing `skip` ranges.

#![cfg(windows)]

use std::ops::Range;
use std::sync::OnceLock;

use windows::core::{HSTRING, PWSTR, RuntimeName};
use windows::Win32::Globalization::{ISpellChecker, ISpellCheckerFactory, ISpellingError};
use windows::Win32::System::Com::CoTaskMemFree;

struct SpellCheckerFactory;
impl RuntimeName for SpellCheckerFactory {
    const NAME: &'static str = "Windows.Globalization.SpellCheckerFactory";
}

/// WinRT objects handed out here are agile (the factory cache holds agile
/// pointers), so sharing the checker across threads is fine.
struct Shared<T>(T);
unsafe impl<T> Send for Shared<T> {}
unsafe impl<T> Sync for Shared<T> {}

/// Activate the spellcheck factory. On a normal Windows install the WinRT
/// class is registered and `RoGetActivationFactory` works; on stripped
/// installs (no HKCR\ActivatableClasses) we fall back to reg-free activation:
/// load the implementation DLL directly and call its DllGetActivationFactory.
unsafe fn activate_factory() -> Option<ISpellCheckerFactory> {
    if let Ok(f) = windows::core::factory::<SpellCheckerFactory, ISpellCheckerFactory>() {
        return Some(f);
    }
    use windows::core::Interface;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::WinRT::IActivationFactory;
    type DllGetActivationFactory = unsafe extern "system" fn(
        windows::core::HSTRING,
        *mut *mut core::ffi::c_void,
    ) -> windows::core::HRESULT;
    let dll = windows::core::HSTRING::from("MsSpellCheckingFacility.dll");
    let h: HMODULE = LoadLibraryW(windows::core::PCWSTR(dll.as_ptr())).ok()?;
    let proc = GetProcAddress(h, windows::core::PCSTR(b"DllGetActivationFactory\0".as_ptr() as *const u8))?;
    let gaf: DllGetActivationFactory = unsafe { core::mem::transmute(proc) };
    let name = windows::core::HSTRING::from(SpellCheckerFactory::NAME);
    let mut raw: *mut core::ffi::c_void = core::ptr::null_mut();
    let hr = unsafe { gaf(core::mem::transmute_copy(&name), &mut raw) };
    if hr != windows::core::HRESULT(0) || raw.is_null() {
        return None;
    }
    let af: IActivationFactory = unsafe { core::mem::transmute(raw) };
    af.cast::<ISpellCheckerFactory>().ok()
}

/// The process-wide checker for the user's default UI language
/// (first entry of the factory's SupportedLanguages).
fn checker() -> Option<&'static ISpellChecker> {
    static CHECKER: OnceLock<Option<Shared<ISpellChecker>>> = OnceLock::new();
    CHECKER
        .get_or_init(|| {
            unsafe {
                let factory = activate_factory()?;
                // prefer the system default language: first supported entry
                let lang = match factory.SupportedLanguages() {
                    Ok(e) => {
                        let mut buf = [PWSTR::null()];
                        let hr = e.Next(&mut buf, None);
                        if hr == windows::core::HRESULT(0) && !buf[0].is_null() {
                            let s = buf[0].to_string().ok();
                            if !buf[0].is_null() {
                                CoTaskMemFree(Some(buf[0].as_ptr() as *mut _));
                            }
                            s
                        } else {
                            None
                        }
                    }
                    Err(_) => None,
                };
                let lang = lang.unwrap_or_else(|| "en-US".to_string());
                let c = factory
                    .CreateSpellChecker(&HSTRING::from(lang.as_str()))
                    .ok()?;
                Some(Shared(c))
            }
        })
        .as_ref()
        .map(|s| &s.0)
}

/// Debug info for the drive harness: why the checker may be unavailable.
pub fn debug_info() -> String {
    unsafe {
        match activate_factory() {
            None => return "factory activation failed (both RoGetActivationFactory and DllGetActivationFactory)".to_string(),
            Some(factory) => {
                let langs = match factory.SupportedLanguages() {
                    Ok(e) => {
                        let mut buf = [PWSTR::null()];
                        let hr = e.Next(&mut buf, None);
                        if hr == windows::core::HRESULT(0) && !buf[0].is_null() {
                            let s = buf[0].to_string().unwrap_or_default();
                            CoTaskMemFree(Some(buf[0].as_ptr() as *mut _));
                            s
                        } else {
                            format!("<none, hr={hr:?}>")
                        }
                    }
                    Err(e) => return format!("SupportedLanguages err: {e:?}"),
                };
                match factory.CreateSpellChecker(&HSTRING::from(langs.as_str())) {
                    Ok(c) => match c.Check(&HSTRING::from("this is worde here")) {
                        Ok(e) => {
                            let mut item: Option<ISpellingError> = None;
                            let hr = e.Next(&mut item);
                            format!("langs={langs:?} check hr={hr:?} item={}", item.is_some())
                        }
                        Err(e) => format!("langs={langs:?} Check err: {e:?}"),
                    },
                    Err(e) => format!("langs={langs:?} CreateSpellChecker err: {e:?}"),
                }
            }
        }
    }
}

/// Map UTF-16 code-unit indices to UTF-8 byte indices for `s`.
fn utf16_to_byte_map(s: &str) -> Vec<usize> {
    let mut map = Vec::with_capacity(s.len() + 1);
    for (b, ch) in s.char_indices() {
        for _ in 0..ch.len_utf16() {
            map.push(b);
        }
    }
    map.push(s.len());
    map
}

/// Misspelled byte ranges in `text` (checked in one COM call), as UTF-8 byte
/// offsets. Empty when the checker is unavailable.
pub fn check(text: &str) -> Vec<Range<usize>> {
    let Some(c) = checker() else { return Vec::new() };
    let h = HSTRING::from(text);
    let errors = match unsafe { c.Check(&h) } {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    let map = utf16_to_byte_map(text);
    let mut out = Vec::new();
    loop {
        let mut item: Option<ISpellingError> = None;
        let hr = unsafe { errors.Next(&mut item) };
        if hr != windows::core::HRESULT(0) || item.is_none() {
            break;
        }
        let item = item.unwrap();
        let (start, len) = match unsafe { (item.StartIndex(), item.Length()) } {
            (Ok(s), Ok(l)) => (s as usize, l as usize),
            _ => continue,
        };
        if start >= map.len() {
            continue;
        }
        let b0 = map[start];
        let b1 = map[(start + len).min(map.len() - 1)];
        if b1 > b0 {
            out.push(b0..b1);
        }
    }
    out
}

/// Replacement suggestions for a (misspelled) word, up to 8.
pub fn suggest(word: &str) -> Vec<String> {
    let Some(c) = checker() else { return Vec::new() };
    let enumr = match unsafe { c.Suggest(&HSTRING::from(word)) } {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    loop {
        let mut buf = [PWSTR::null()];
        let hr = unsafe { enumr.Next(&mut buf, None) };
        if hr != windows::core::HRESULT(0) || buf[0].is_null() {
            break;
        }
        if let Ok(s) = unsafe { buf[0].to_string() } {
            out.push(s);
        }
        unsafe { CoTaskMemFree(Some(buf[0].as_ptr() as *mut _)) };
        if out.len() >= 8 {
            break;
        }
    }
    out
}

/// Misspelled byte ranges in `src`, dropping any misspelling that intersects
/// a `skip` range (concealed structural runs, code spans, image constructs —
/// a word straddling a marker boundary is markup, not prose).
/// Guarded to keep keystroke latency flat on huge documents.
pub fn spellcheck_source(src: &str, skip: &[Range<usize>]) -> Vec<Range<usize>> {
    if src.len() > 500_000 {
        return Vec::new();
    }
    check(src)
        .into_iter()
        .filter(|r| !skip.iter().any(|s| s.start < r.end && r.start < s.end))
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn utf16_map_ascii_and_cjk() {
        assert_eq!(super::utf16_to_byte_map("ab"), vec![0, 1, 2]);
        // 你 is 3 UTF-8 bytes, 1 UTF-16 unit
        assert_eq!(super::utf16_to_byte_map("a你b"), vec![0, 1, 4, 5]);
    }

    #[test]
    fn checker_available_and_flags_misspelling() {
        // On stripped Windows installs without the WinRT spellcheck class
        // registered, activation fails and the editor degrades gracefully
        // (no squiggles) — skip the assertions there.
        if super::checker().is_none() {
            eprintln!("spellchecker unavailable here: {}", super::debug_info());
            return;
        }
        let src = "this is a mispelled wordd here";
        let r = super::check(src);
        assert!(!r.is_empty(), "expected at least one misspelling");
        for range in &r {
            assert!(src.is_char_boundary(range.start) && src.is_char_boundary(range.end));
        }
        let sugg = super::suggest("worde");
        assert!(sugg.iter().any(|s| s == "word"), "suggestions: {sugg:?}");
    }
}
