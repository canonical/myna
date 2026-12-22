//! Mechanical AST layering checks across the Rust workspace, modeled on
//! warty-whisperer's `orchestrator/tests/layering.rs`.
//!
//! Enforced invariants:
//! 1. `myna-orchestrator/src/fsm.rs` is a pure sans-I/O state machine: it
//!    never imports or names `tokio`, `std::net`, `std::fs`, or `std::process`.
//! 2. `myna-platform/src/` holds desktop-neutral contracts only: it never
//!    imports toolkit or desktop service crates (`gtk4`, `gtk`, `libadwaita`,
//!    `adw`, `gio`, `zbus`, `x11rb`).
//!    `myna-platform-linux/src/` links no GUI toolkit either, so a command-line
//!    tool can use its backends.
//! 3. Pure widgets (`myna-config/src/ui/`) and domain/controller modules in
//!    `myna-config/src/` never import `adapters::` directly (only designated
//!    composition roots wire concrete adapters).
//! 4. No production module outside the designated platform/diagnostics roots
//!    reads `XDG_CURRENT_DESKTOP`, `WAYLAND_DISPLAY`, `DISPLAY`, or
//!    `XDG_SESSION_TYPE`.
//! 5. `myna-core/src/` and `myna-graphs/src/` stay free of GLib/GIO and GUI
//!    toolkits (`gio`, `glib`, `gtk4`, `gtk`, `libadwaita`, `adw`).
//! 6. `myna-cli` and `myna-providers` never depend on the daemon or a GUI
//!    process crate: the command line runs the core without the daemon.

use std::path::{Path, PathBuf};

use proc_macro2::{TokenStream, TokenTree};
use syn::visit::{self, Visit};

const DESKTOP_ENV_VARS: &[&str] = &[
    "XDG_CURRENT_DESKTOP",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XDG_SESSION_TYPE",
];

/// Files allowed to reference desktop/session environment variable names in
/// production code (composition roots, session detection, diagnostics summary,
/// and `IBus` bus-address file lookup).
const DESKTOP_ENV_ALLOWLIST: &[&str] = &[
    "myna-platform/src/session.rs",
    "myna-config/src/platform/mod.rs",
    "myna-control/src/machine.rs",
    "myna-config/src/hud_host/run.rs",
    "myna-hud/src/platform.rs",
    "myna-hud/src/clipboard.rs",
    "myna-desktop/src/platform.rs",
    "myna-platform-linux/src/inject/ibus/address/mod.rs",
    "myna-platform-linux/src/inject/ibus/address/snap_tests.rs",
];

/// Composition-root files in `myna-config/src/` that are permitted to wire
/// concrete `adapters::` types into ports.
const MYNA_CONFIG_ADAPTER_ROOTS: &[&str] = &[
    "myna-config/src/app/mod.rs",
    // The root executor `pkexec` starts: it runs the plan the adapter checks.
    "myna-config/src/main.rs",
    "myna-config/src/lib.rs",
    // Test rig: stands a snap runtime up under the UI.
    "myna-config/src/backend_ui/tests.rs",
    "myna-config/src/backend_ui/apply/snap_tests.rs",
    // The one place that names the packaging an older daemon must be.
    "myna-config/src/daemon_packaging.rs",
];

fn client_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn rust_files_under(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            rust_files_under(&path, out)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn is_test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Ident>()
                .is_ok_and(|ident| ident == "test")
    })
}

/// Finds references to any forbidden module/crate identifier in `use` items,
/// multi-segment paths, or macro token streams (outside `#[cfg(test)]`).
#[derive(Debug)]
struct ForbiddenPathFinder<'a> {
    forbidden: &'a [&'a str],
    hits: Vec<(usize, String)>,
}

impl<'a> ForbiddenPathFinder<'a> {
    fn new(forbidden: &'a [&'a str]) -> Self {
        Self {
            forbidden,
            hits: Vec::new(),
        }
    }

    fn check_ident(&mut self, ident: &syn::Ident) {
        let name = ident.to_string();
        if self.forbidden.contains(&name.as_str()) {
            self.hits.push((ident.span().start().line, name));
        }
    }

    fn scan_tokens(&mut self, tokens: TokenStream) {
        let is_path_sep = |tree: Option<&TokenTree>| matches!(tree, Some(TokenTree::Punct(p)) if p.as_char() == ':');
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        let mut previous = None;
        let mut iter = trees.iter().peekable();
        while let Some(tree) = iter.next() {
            match tree {
                TokenTree::Group(group) => self.scan_tokens(group.stream()),
                TokenTree::Ident(ident)
                    if is_path_sep(previous) || is_path_sep(iter.peek().copied()) =>
                {
                    self.check_ident(ident);
                }
                TokenTree::Ident(_) | TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
            previous = Some(tree);
        }
    }
}

impl<'ast> Visit<'ast> for ForbiddenPathFinder<'_> {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if !is_test_only(&node.attrs) {
            visit::visit_item_mod(self, node);
        }
    }

    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        if !is_test_only(&node.attrs) {
            visit::visit_item_fn(self, node);
        }
    }

    fn visit_use_path(&mut self, node: &'ast syn::UsePath) {
        self.check_ident(&node.ident);
        visit::visit_use_path(self, node);
    }

    fn visit_use_name(&mut self, node: &'ast syn::UseName) {
        self.check_ident(&node.ident);
    }

    fn visit_use_rename(&mut self, node: &'ast syn::UseRename) {
        self.check_ident(&node.ident);
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        if node.segments.len() > 1 {
            for segment in &node.segments {
                self.check_ident(&segment.ident);
            }
        }
        visit::visit_path(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        self.scan_tokens(node.tokens.clone());
        visit::visit_macro(self, node);
    }
}

fn forbidden_paths(source: &str, forbidden: &[&str]) -> syn::Result<Vec<(usize, String)>> {
    let mut finder = ForbiddenPathFinder::new(forbidden);
    finder.visit_file(&syn::parse_file(source)?);
    Ok(finder.hits)
}

/// Finds string literals matching desktop/session env var names outside `#[cfg(test)]`.
#[derive(Debug, Default)]
struct DesktopEnvFinder {
    hits: Vec<(usize, String)>,
}

impl<'ast> Visit<'ast> for DesktopEnvFinder {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if !is_test_only(&node.attrs) {
            visit::visit_item_mod(self, node);
        }
    }

    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        if !is_test_only(&node.attrs) {
            visit::visit_item_fn(self, node);
        }
    }

    fn visit_lit_str(&mut self, node: &'ast syn::LitStr) {
        let value = node.value();
        if DESKTOP_ENV_VARS.contains(&value.as_str()) {
            self.hits.push((node.span().start().line, value));
        }
    }
}

fn desktop_env_literals(source: &str) -> syn::Result<Vec<(usize, String)>> {
    let mut finder = DesktopEnvFinder::default();
    finder.visit_file(&syn::parse_file(source)?);
    Ok(finder.hits)
}

/// The crate names a manifest's dependency tables (any of them) declare.
fn declared_dependencies(manifest: &str) -> Vec<String> {
    let mut in_dependencies = false;
    let mut names = Vec::new();
    for line in manifest.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[') {
            in_dependencies = header.trim_end_matches(']').ends_with("dependencies");
        } else if in_dependencies && let Some((name, _)) = line.split_once('=') {
            names.push(name.trim().split('.').next().unwrap_or_default().to_owned());
        }
    }
    names
}

#[test]
fn command_line_and_providers_do_not_link_the_daemon_or_gui_crates() {
    let processes = [
        "myna-desktop",
        "myna-config",
        "myna-hud",
        "myna-captions",
        "myna-cli",
    ];
    for krate in ["myna-cli", "myna-providers"] {
        let manifest =
            std::fs::read_to_string(client_dir().join(krate).join("Cargo.toml")).unwrap();
        let linked: Vec<_> = declared_dependencies(&manifest)
            .into_iter()
            .filter(|name| name != krate && processes.contains(&name.as_str()))
            .collect();
        assert!(
            linked.is_empty(),
            "{krate} must run without the daemon, but depends on {linked:?}"
        );
    }
}

#[test]
fn dependency_detector_reads_every_table_form() {
    let manifest = "[package]\nname = \"x\"\n[dependencies]\nmyna-core = { path = \"..\" }\n\
        myna-desktop.workspace = true\n[dev-dependencies]\nmyna-hud = \"1\"\n\
        [target.'cfg(unix)'.dependencies]\nmyna-config = \"1\"\n[lints]\nworkspace = true\n";
    assert_eq!(
        declared_dependencies(manifest),
        ["myna-core", "myna-desktop", "myna-hud", "myna-config"]
    );
}

#[test]
fn orchestrator_fsm_is_pure_sans_io() {
    let path = client_dir().join("myna-orchestrator/src/fsm.rs");
    let source = std::fs::read_to_string(&path).unwrap();
    let hits = forbidden_paths(&source, &["tokio", "net", "fs", "process"]).unwrap();
    assert!(
        hits.is_empty(),
        "myna-orchestrator/src/fsm.rs must stay sans-I/O: {hits:?}"
    );
}

#[test]
fn core_and_graphs_crates_never_imports_gio_glib_or_toolkits() {
    let forbidden = ["gio", "glib", "gtk4", "gtk", "libadwaita", "adw"];
    let mut violations = Vec::new();
    for crate_name in ["myna-core", "myna-graphs"] {
        let dir = client_dir().join(crate_name).join("src");
        let mut files = Vec::new();
        rust_files_under(&dir, &mut files).unwrap();
        assert_ne!(files, <[PathBuf; 0]>::default(), "{crate_name}/src empty");
        for file in files {
            let source = std::fs::read_to_string(&file).unwrap();
            for (line, name) in forbidden_paths(&source, &forbidden).unwrap() {
                violations.push(format!(
                    "{}:{line}: forbidden import `{name}`",
                    file.display()
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "myna-core/src/ and myna-graphs/src/ must remain free of GLib/GIO and GUI toolkits:\n{}",
        violations.join("\n")
    );
}

#[test]
fn platform_crate_never_imports_toolkits_or_dbus() {
    let dir = client_dir().join("myna-platform/src");
    let mut files = Vec::new();
    rust_files_under(&dir, &mut files).unwrap();
    assert_ne!(files, <[PathBuf; 0]>::default());
    let forbidden = ["gtk4", "gtk", "libadwaita", "adw", "gio", "zbus", "x11rb"];
    let mut violations = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        for (line, name) in forbidden_paths(&source, &forbidden).unwrap() {
            violations.push(format!(
                "{}:{line}: forbidden import `{name}`",
                file.display()
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "myna-platform/src/ must remain toolkit- and service-neutral:\n{}",
        violations.join("\n")
    );
}

#[test]
fn platform_linux_crate_never_imports_toolkits() {
    let dir = client_dir().join("myna-platform-linux/src");
    let mut files = Vec::new();
    rust_files_under(&dir, &mut files).unwrap();
    assert_ne!(files, <[PathBuf; 0]>::default());
    let forbidden = ["gtk4", "gtk", "libadwaita", "adw", "gdk4", "x11rb"];
    let mut violations = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        for (line, name) in forbidden_paths(&source, &forbidden).unwrap() {
            violations.push(format!(
                "{}:{line}: forbidden import `{name}`",
                file.display()
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "myna-platform-linux/src/ must stay free of GUI toolkits:\n{}",
        violations.join("\n")
    );
}

#[test]
fn myna_config_non_root_modules_never_import_adapters() {
    let client = client_dir();
    let dir = client.join("myna-config/src");
    let mut files = Vec::new();
    rust_files_under(&dir, &mut files).unwrap();
    assert!(files.len() > 20);
    let mut violations = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&client)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel.starts_with("myna-config/src/adapters/")
            || MYNA_CONFIG_ADAPTER_ROOTS.contains(&rel.as_str())
        {
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        for (line, name) in forbidden_paths(&source, &["adapters"]).unwrap() {
            violations.push(format!("{rel}:{line}: forbidden reference to `{name}`"));
        }
    }
    assert!(
        violations.is_empty(),
        "Non-root myna-config modules must go through ports:: or platform::, not adapters:::\n{}",
        violations.join("\n")
    );
}

#[test]
fn desktop_env_vars_stay_in_designated_roots() {
    let client = client_dir();
    let mut violations = Vec::new();
    for entry in std::fs::read_dir(&client).unwrap() {
        let crate_dir = entry.unwrap().path();
        if !crate_dir.join("Cargo.toml").is_file() {
            continue;
        }
        let mut files = Vec::new();
        rust_files_under(&crate_dir.join("src"), &mut files).unwrap();
        for file in files {
            let rel = file
                .strip_prefix(&client)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if DESKTOP_ENV_ALLOWLIST.contains(&rel.as_str()) {
                continue;
            }
            let source = std::fs::read_to_string(&file).unwrap();
            for (line, var) in desktop_env_literals(&source).unwrap() {
                violations.push(format!("{rel}:{line}: reads `{var}` outside platform root"));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Desktop/session env vars must only be read in designated platform roots:\n{}",
        violations.join("\n")
    );
}

#[test]
fn detector_flags_use_qualified_path_and_macro_body() {
    let src = r"
use crate::adapters::foo;
fn f() {
    let _ = crate::adapters::Bar::new();
    let _ = vec![crate::adapters::Baz::new()];
}
";
    let hits = forbidden_paths(src, &["adapters"]).unwrap();
    assert_eq!(hits.len(), 3, "{hits:?}");
}

#[test]
fn detector_flags_desktop_env_var_and_ignores_cfg_test() {
    let src = r#"
fn prod() -> Option<String> {
    std::env::var("XDG_CURRENT_DESKTOP").ok()
}
#[cfg(test)]
mod tests {
    fn helper() {
        let _ = "WAYLAND_DISPLAY";
    }
}
"#;
    let hits = desktop_env_literals(src).unwrap();
    assert_eq!(hits, vec![(3, "XDG_CURRENT_DESKTOP".to_owned())]);
}
