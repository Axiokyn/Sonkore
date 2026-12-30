//! The paths of the document portal, what a Flatpak gets from the system's
//! file dialogs: `/run/user/<uid>/doc/<id>/<name>`.

/// A document portal path split up: `/run/user/<uid>/doc/<id>/<name>[/inside]`
/// (or `/run/flatpak/doc/…`) gives `(id, inside)`, where `<name>` is the
/// shared file itself, or the shared folder and `inside` what was reached
/// through it (empty or starting with `/`).
pub fn split_document_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/run/")?;
    let rest = if let Some(r) = rest.strip_prefix("flatpak/") {
        r
    } else {
        let r = rest.strip_prefix("user/")?;
        let slash = r.find('/')?;
        let uid = &r[..slash];
        if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        &r[slash + 1..]
    };
    let rest = rest.strip_prefix("doc/")?;
    let slash = rest.find('/')?;
    let id = &rest[..slash];
    let rest = &rest[slash + 1..];
    if id.is_empty() {
        return None;
    }
    let name_end = rest.find('/').unwrap_or(rest.len());
    if name_end == 0 {
        return None; // the name must not be empty
    }
    Some((id, &rest[name_end..]))
}

/// The name a save dialog granted when the one written was refused: a
/// document folder holds only the name the file chooser portal granted, and
/// a default suffix added afterwards ("eq" -> "eq.txt") is not it.
pub fn granted_name(path: &str) -> Option<&str> {
    split_document_path(path)?;
    let (stem, suffix) = path.rsplit_once('.')?;
    // `<root>/<id>/<name>.<suffix>`: the suffix holds no `/` and no `.`, and
    // the name is the document itself, not something inside a folder.
    if suffix.is_empty() || suffix.contains('/') {
        return None;
    }
    let (_, inside) = split_document_path(stem)?;
    inside.is_empty().then_some(stem)
}
