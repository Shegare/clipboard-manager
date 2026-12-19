use std::sync::Arc;

use super::{Payload, files};

pub(super) const TEXT_MIMES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
pub(super) const PNG_MIME: &str = "image/png";

pub(super) enum Received {
    Data { payload: Payload, retain: bool },
    WebLinks,
}

pub(super) fn choose_mime<'a>(mimes: &'a [String], own_mime: &str) -> Option<&'a String> {
    if mimes.iter().any(|mime| mime == own_mime) {
        return None;
    }
    find_mime(mimes, &files::MIMES)
        .or_else(|| find_mime(mimes, &[PNG_MIME]))
        .or_else(|| find_mime(mimes, &TEXT_MIMES))
}

pub(super) fn find_mime<'a>(mimes: &'a [String], preferences: &[&str]) -> Option<&'a String> {
    preferences.iter().find_map(|preferred| {
        mimes
            .iter()
            .find(|mime| mime.eq_ignore_ascii_case(preferred))
    })
}

pub(super) fn decode(mime: &str, bytes: Vec<u8>) -> Option<Received> {
    let (payload, retain) = if mime.eq_ignore_ascii_case(PNG_MIME) {
        (Payload::Png(Arc::new(bytes)), true)
    } else {
        let text = String::from_utf8(bytes).ok()?;
        if mime.eq_ignore_ascii_case(files::GNOME_FILES) {
            let (copy, lines) = files::gnome_operation(&text)?;
            (Payload::Files(files::decode(lines)?.into()), copy)
        } else if mime.eq_ignore_ascii_case(files::URI_LIST) {
            if files::web_links(&text) {
                return Some(Received::WebLinks);
            }
            // With no explicit operation, leave ownership and any cut semantics to the source.
            (Payload::Files(files::decode(&text)?.into()), false)
        } else {
            (Payload::Text(text.into()), true)
        }
    };
    Some(Received::Data { payload, retain })
}
