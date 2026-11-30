//! What kind of content a selection offers, from its mime types alone.

/// The mime type a password manager offers to mark a secret.
const SECRET_HINT: &str = "x-kde-passwordManagerHint";
const FILE_LISTS: [&str; 2] = ["text/uri-list", "x-special/gnome-copied-files"];
const X11_TEXT: [&str; 3] = ["UTF8_STRING", "STRING", "TEXT"];

/// `files`, `image`, `text` or `other`, in that order of precedence: a
/// copied file also offers its path as text, and a copied image often offers
/// HTML that points at it.
pub fn mime_class<S: AsRef<str>>(mime_types: &[S]) -> &'static str {
    let offers = |matches: &dyn Fn(&str) -> bool| {
        mime_types
            .iter()
            .any(|mime_type| matches(mime_type.as_ref()))
    };
    if offers(&|mime_type| FILE_LISTS.contains(&mime_type)) {
        "files"
    } else if offers(&|mime_type| mime_type.starts_with("image/")) {
        "image"
    } else if offers(&|mime_type| mime_type.starts_with("text/") || X11_TEXT.contains(&mime_type)) {
        "text"
    } else {
        "other"
    }
}

/// Whether the source marked its content as a secret.
pub fn offers_secret_hint<S: AsRef<str>>(mime_types: &[S]) -> bool {
    mime_types
        .iter()
        .any(|mime_type| mime_type.as_ref() == SECRET_HINT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_copy_is_files_even_though_it_offers_text() {
        assert_eq!(mime_class(&["text/plain", "text/uri-list"]), "files");
        assert_eq!(mime_class(&["text/html", "image/png"]), "image");
        assert_eq!(mime_class(&["UTF8_STRING"]), "text");
        assert_eq!(mime_class(&["application/x-color"]), "other");
        assert_eq!(mime_class::<&str>(&[]), "other");
    }

    #[test]
    fn the_password_manager_hint_marks_a_secret() {
        assert!(offers_secret_hint(&["text/plain", SECRET_HINT]));
        assert!(!offers_secret_hint(&["text/plain"]));
    }
}
