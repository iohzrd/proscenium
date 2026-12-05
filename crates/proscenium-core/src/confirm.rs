use proscenium_types::MAX_DEVICE_NAME_LEN;

/// `name` without control characters and at most `MAX_DEVICE_NAME_LEN` characters long,
/// for the text of a confirmation. Device names come from other devices; a line break
/// in one could add lines to the dialog text.
pub fn dialog_device_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(MAX_DEVICE_NAME_LEN)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialog_device_name_removes_control_characters() {
        assert_eq!(dialog_device_name("Linux"), "Linux");
        assert_eq!(dialog_device_name("a\n\nb\u{7}c"), "abc");
        assert_eq!(
            dialog_device_name(&"x".repeat(MAX_DEVICE_NAME_LEN + 5)).len(),
            MAX_DEVICE_NAME_LEN
        );
    }
}
