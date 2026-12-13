//! The Simplified Chinese wheel font can omit kana and some traditional kanji.
use unicode_normalization::UnicodeNormalization;
use wana_kana::ConvertJapanese;
use windows_sys::Win32::Globalization::{LCMapStringEx, LCMAP_SIMPLIFIED_CHINESE};

fn kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{309f}' | '\u{30a1}'..='\u{30ff}' | '\u{ff66}'..='\u{ff9f}')
}

/// Keep the Latin spelling and CJK characters. Only transliterate contiguous kana runs so
/// names like "YOASOBI" and the capitalization in a track's English title survive.
fn romanize(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut start = None;
    for (at, ch) in text.char_indices() {
        if kana(ch) {
            start.get_or_insert(at);
        } else {
            if let Some(from) = start.take() { result.push_str(&text[from..at].nfkc().collect::<String>().to_romaji()); }
            result.push(ch);
        }
    }
    if let Some(from) = start { result.push_str(&text[from..].nfkc().collect::<String>().to_romaji()); }
    result
}

fn simplified(text: String) -> String {
    let src: Vec<u16> = text.encode_utf16().collect();
    if src.is_empty() { return text; }
    let locale = [b'z' as u16, b'h' as u16, b'-' as u16, b'C' as u16, b'N' as u16, 0];
    let map = |dst: &mut [u16]| unsafe {
        LCMapStringEx(locale.as_ptr(), LCMAP_SIMPLIFIED_CHINESE, src.as_ptr(), src.len() as i32,
            if dst.is_empty() { std::ptr::null_mut() } else { dst.as_mut_ptr() }, dst.len() as i32,
            std::ptr::null(), std::ptr::null(), 0)
    };
    let size = map(&mut []);
    if size <= 0 { return text; }
    let mut dst = vec![0; size as usize];
    if map(&mut dst) != size { return text; }
    String::from_utf16(&dst).unwrap_or(text)
}

fn remove_repeated_alias(text: String) -> String {
    let Some(without_close) = text.trim_end().strip_suffix([')', '）']) else { return text; };
    let Some((main, alias)) = without_close.rsplit_once(['(', '（']) else { return text; };
    let identifier = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let a = identifier(main);
    if !a.is_empty() && a == identifier(alias) { main.trim_end().to_owned() } else { text }
}

pub fn normalize_song(song: &mut (String, String)) {
    if !song.0.chars().chain(song.1.chars()).any(kana) { return; }
    song.0 = remove_repeated_alias(simplified(romanize(&song.0)));
    song.1 = remove_repeated_alias(simplified(romanize(&song.1)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn japanese_wheel_metadata_keeps_readable_spellings() {
        let mut song = ("IRIS OUT".into(), "米津玄師 (よねづ けんし)".into());
        normalize_song(&mut song);
        assert_eq!(song.0, "IRIS OUT");
        assert!(song.1.starts_with("米津玄师"));
        assert!(!song.1.chars().any(kana));
        let mut song = ("光年".into(), "Omoinotake (オモイノタケ)".into());
        normalize_song(&mut song);
        assert_eq!(song.1, "Omoinotake");
    }
}
