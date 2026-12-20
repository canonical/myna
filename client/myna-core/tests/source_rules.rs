//! AST-based source rules that clippy does not cover, checked across every
//! production Rust source file in `client/*/src/`:
//!
//! - Renamed-binding error drops: `.map_err(|_e| ...)`, `.or_else(|_e| ...)`,
//!   `.unwrap_or_else(|_e| ...)`, `.map_or_else(|_e| ...)`.
//! - Dropping a `Result` from an operation whose failure matters:
//!   `drop(x.<wait|join|send|try_send|send_blocking|write|write_all|flush|close|shutdown>(...))`.
//!
//! Test-only files (`#![cfg(test)]`) and modules (`#[cfg(test)]`) are skipped
//! so test harnesses stay readable while production code keeps every error cause.

use std::path::{Path, PathBuf};

use syn::visit::{self, Visit};

const ERROR_CLOSURE_METHODS: &[&str] = &["map_err", "or_else", "unwrap_or_else", "map_or_else"];

const RESULT_CALLS: &[&str] = &[
    "wait",
    "join",
    "send",
    "try_send",
    "send_blocking",
    "write",
    "write_all",
    "flush",
    "close",
    "shutdown",
];

fn workspace_client_dir() -> PathBuf {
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

fn production_files() -> std::io::Result<Vec<PathBuf>> {
    let client = workspace_client_dir();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&client)? {
        let crate_dir = entry?.path();
        if !crate_dir.join("Cargo.toml").is_file() {
            continue;
        }
        rust_files_under(&crate_dir.join("src"), &mut files)?;
    }
    files.sort();
    Ok(files)
}

fn is_test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Ident>()
                .is_ok_and(|ident| ident == "test")
    })
}

fn is_ignored_binding(pattern: &syn::Pat, allow_bare: bool) -> bool {
    if let syn::Pat::Type(typed) = pattern {
        return is_ignored_binding(&typed.pat, allow_bare);
    }
    if let syn::Pat::Ident(ident) = pattern {
        return ident.ident.to_string().starts_with('_');
    }
    allow_bare && matches!(pattern, syn::Pat::Wild(_))
}

fn unwrap_await(expr: &syn::Expr) -> &syn::Expr {
    if let syn::Expr::Await(awaited) = expr {
        &awaited.base
    } else {
        expr
    }
}

#[derive(Debug, Default)]
struct DroppedErrors {
    found: Vec<(usize, String)>,
}

impl<'ast> Visit<'ast> for DroppedErrors {
    fn visit_file(&mut self, node: &'ast syn::File) {
        if !is_test_only(&node.attrs) {
            visit::visit_file(self, node);
        }
    }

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

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        if !is_test_only(&node.attrs) {
            visit::visit_impl_item_fn(self, node);
        }
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        let method = node.method.to_string();
        if ERROR_CLOSURE_METHODS.contains(&method.as_str()) {
            for arg in &node.args {
                if let syn::Expr::Closure(closure) = arg {
                    if closure.inputs.len() == 1
                        && closure
                            .inputs
                            .first()
                            .is_some_and(|input| is_ignored_binding(input, method == "map_err"))
                    {
                        self.found.push((
                            node.method.span().start().line,
                            format!(".{method}(|_...| ...) throws the error away"),
                        ));
                    }
                }
            }
        }
        visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if let syn::Expr::Path(func) = &*node.func {
            if func.path.is_ident("drop") {
                if let Some(arg) = node.args.first() {
                    if let syn::Expr::MethodCall(call) = unwrap_await(arg) {
                        if RESULT_CALLS.contains(&call.method.to_string().as_str()) {
                            self.found.push((
                                call.method.span().start().line,
                                format!("drop(....{}()) throws its Result away", call.method),
                            ));
                        }
                    }
                }
            }
        }
        visit::visit_expr_call(self, node);
    }
}

fn dropped_errors(source: &str) -> syn::Result<Vec<(usize, String)>> {
    let mut finder = DroppedErrors::default();
    finder.visit_file(&syn::parse_file(source)?);
    Ok(finder.found)
}

#[test]
fn no_production_error_is_thrown_away() {
    let files = production_files().unwrap();
    assert!(files.len() > 50, "found only {} Rust files", files.len());
    let mut violations = Vec::new();
    for file in files {
        // Skip test-only support modules compiled under non-default features.
        let text = file.to_string_lossy();
        if text.ends_with("/testing.rs")
            || text.ends_with("/mock.rs")
            || text.ends_with("/fake.rs")
            || text.ends_with("/lifecycle_tests.rs")
            || text.contains("/conformance/")
            || text.contains("/testing/")
        {
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        for (line, what) in dropped_errors(&source).unwrap() {
            violations.push(format!("{}:{line}: {what}", file.display()));
        }
    }
    assert!(
        violations.is_empty(),
        "Propagate the error with `?`, wrap it with its cause, or log it in an explicit Err arm:\n{}",
        violations.join("\n")
    );
}

#[test]
fn ignores_cfg_test_files() {
    let src = r#"
#![cfg(test)]
fn fake_provider(stream: &mut impl std::io::Write) {
    drop(stream.write_all(b"reply"));
}
"#;
    assert_eq!(
        dropped_errors(src).unwrap(),
        <[(usize, String); 0]>::default()
    );
}

#[test]
fn flags_renamed_error_closure_bindings() {
    let src = r#"
fn f(r: Result<i32, String>) -> Result<i32, &'static str> {
    let _ = r.unwrap_or_else(|_err| 0);
    r.map_err(|_e| "bad")
}
"#;
    let found = dropped_errors(src).unwrap();
    assert_eq!(found.len(), 2, "{found:?}");
}

#[test]
fn flags_drop_of_result_calls_including_awaited() {
    let src = r"
async fn f(mut child: Child, tx: Sender) {
    drop(child.wait());
    drop(tx.send(1).await);
}
";
    let found = dropped_errors(src).unwrap();
    assert_eq!(found.len(), 2, "{found:?}");
}

#[test]
fn ignores_cfg_test_modules() {
    let src = r"
#[cfg(test)]
mod tests {
    fn helper(mut child: Child) {
        drop(child.wait());
    }
}
";
    let found = dropped_errors(src).unwrap();
    assert!(found.is_empty(), "{found:?}");
}
