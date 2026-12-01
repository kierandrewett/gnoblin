//! The package entries an editor reads: what a bare `gnoblin` or `gnoblin/std` is.

/// The text of the entry module of `package` (the specifier a script imports it by: `gnoblin` or `gnoblin/std`) as an editor and a
/// type checker read it, or `None` for a name that is no package.
///
/// A shell that imports no deep module of the library runs on the native library, where the entry `gnoblin` is the
/// generated classes of the core (and the global `gnoblin`), and `gnoblin/std` is the generated classes of the std, whose
/// import also adds the std's members to the core's. The editor entry re-exports the same declarations, so a script that
/// names `Workspace` is checked against the class it runs. The global `gnoblin` is declared by `gnoblin.d.ts`, so the entry
/// has no counterpart of the runtime's assignment to it.
#[must_use]
pub fn package_entry(package: &str) -> Option<&'static str> {
    match package {
        "gnoblin" => Some("export * from \"gnoblin/generated/verbs\";\nexport * from \"gnoblin/generated/objects\";\n"),
        "gnoblin/std" => Some("import \"gnoblin\";\nexport * from \"gnoblin/std/generated/objects\";\n"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::package_entry;

    #[test]
    fn the_two_packages_have_an_entry_and_nothing_else_does() {
        assert!(package_entry("gnoblin").is_some_and(|text| text.contains("gnoblin/generated/objects")));
        assert!(package_entry("gnoblin/std").is_some_and(|text| text.contains("gnoblin/std/generated/objects")));
        assert_eq!(package_entry("gnoblin/std/scene"), None);
        assert_eq!(package_entry("gnoblin/host"), None);
        assert_eq!(package_entry("gnoblin-core"), None, "the old specifier is no package");
        assert_eq!(package_entry("gnoblin-std"), None, "the old specifier is no package");
    }
}
