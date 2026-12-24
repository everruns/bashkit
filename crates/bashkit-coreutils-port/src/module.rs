//! Module mode — vendor a uucore module into bashkit.
//!
//! Algorithm:
//! 1. Load the manifest and look up the requested module entry.
//! 2. Walk every `.rs` file under the entry's `source` (single file
//!    or directory, depth-recursive).
//! 3. Strip upstream top-level `#[cfg(test)]` items and rustdoc attrs;
//!    both assume the original uucore crate topology, while bashkit
//!    tests and documents the integrated generated module.
//! 4. For each file, parse with syn and walk top-level `use` items:
//!    - `use fluent::*;` (or any `fluent::...`) → hard error: the
//!      module is not safely vendorable without code changes. No
//!      manifest stanza can permit it — it is a runtime dependency.
//!    - `use uucore::translate;` / `translate::*` → same hard error
//!      class (Fluent is the i18n boundary), *unless* a `fluent`
//!      substitution opts that macro into port-time resolution, in
//!      which case the import is dropped and every invocation folds
//!      to a literal (see [`FluentResolver`]).
//!    - any uucore-crate path (`uucore::`, `crate::`) must match a
//!      manifest substitution prefix. Unmatched paths abort the port so
//!      unexpected uucore runtime references surface explicitly. Relative
//!      `self::`/`super::` paths stay inside the vendored module tree.
//!    - matched `error` actions abort with a policy-rejection message.
//!    - matched `replace_with` actions are rewritten in place (see
//!      [`apply_substitutions`]). Use-paths starting with the prefix
//!      have the matched segments swapped for `target`; if the leaf
//!      changes an `as <orig>` rename is added.
//!    - matched `inline` actions vendor the file at `inline_source`
//!      next to the module's output dir and rewrite the use-path to
//!      `crate::builtins::generated::<leaf>::…` so the vendored module
//!      compiles from any nested depth.
//! 5. Fold opted-in i18n macros (step 4's `fluent` action), in
//!    expression position and inside attribute token streams alike
//!    (uutils renders `FormatError` through thiserror
//!    `#[error("{}", translate!("k"))]` attributes), then, if any
//!    `replace_with` / `inline` / `fluent` substitution is in scope, emit
//!    the rewritten AST via `prettyplease::unparse` (use groups become
//!    individual `use` items as a side effect). Otherwise the source is
//!    written verbatim. A banner is prepended either way.
//! 6. After the primary tree, every `inline` substitution drives a
//!    second port pass on its `inline_source`, with the same enforce
//!    plus rewrite policy applied so transitive uucore references still
//!    surface explicitly.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use proc_macro2::{Group, Span, TokenStream, TokenTree};
use quote::{ToTokens, quote};
use syn::visit_mut::{self, VisitMut};
use syn::{Expr, Ident, Item, ItemUse, LitStr, UseTree, parse_quote};

use crate::ftl::{Segment, parse_ftl, parse_pattern};
use crate::manifest::{Action, Manifest, Module, Substitution};

pub fn run(
    uutils_dir: &Path,
    module_name: &str,
    rev: &str,
    manifest_path: &Path,
    out_base: &Path,
) -> Result<Vec<PathBuf>> {
    let manifest_text = std::fs::read_to_string(manifest_path).with_context(|| {
        format!(
            "read vendored manifest {} (override with $BASHKIT_VENDORED_TOML)",
            manifest_path.display()
        )
    })?;
    let manifest = Manifest::parse(&manifest_text)
        .with_context(|| format!("parse manifest {}", manifest_path.display()))?;
    let module = manifest.find(module_name).ok_or_else(|| {
        anyhow!(
            "module '{}' not declared in {} — add a [[modules]] stanza",
            module_name,
            manifest_path.display()
        )
    })?;

    let src_root = uutils_dir.join(&module.source);
    if !src_root.exists() {
        bail!(
            "manifest source path does not exist: {} (uutils dir: {})",
            src_root.display(),
            uutils_dir.display()
        );
    }
    let out_root = out_base.join(&module.out);
    let fluent = FluentResolver::build(uutils_dir, module)?;

    let mut written = Vec::new();
    if src_root.is_file() {
        port_file(&src_root, &out_root, module, rev, &module.source, &fluent)?;
        written.push(out_root);
    } else {
        port_dir(
            &src_root,
            &out_root,
            module,
            rev,
            &module.source,
            &fluent,
            &mut written,
        )?;
    }

    // Inline-vendor any `action = "inline"` substitutions alongside the
    // module. The inlined files land next to the module's `out` dir so
    // rewritten paths can resolve them as siblings.
    port_inlined(uutils_dir, module, rev, out_base, &fluent, &mut written)?;

    Ok(written)
}

fn port_dir(
    src_dir: &Path,
    out_dir: &Path,
    module: &Module,
    rev: &str,
    rel_root: &str,
    fluent: &FluentResolver,
    written: &mut Vec<PathBuf>,
) -> Result<()> {
    std::fs::create_dir_all(out_dir)
        .with_context(|| format!("create output dir {}", out_dir.display()))?;
    let entries = std::fs::read_dir(src_dir)
        .with_context(|| format!("read source dir {}", src_dir.display()))?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        if path.is_dir() {
            let sub_out = out_dir.join(&name);
            let sub_rel = format!("{rel_root}/{}", name.to_string_lossy());
            port_dir(&path, &sub_out, module, rev, &sub_rel, fluent, written)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            let sub_out = out_dir.join(&name);
            let sub_rel = format!("{rel_root}/{}", name.to_string_lossy());
            port_file(&path, &sub_out, module, rev, &sub_rel, fluent)?;
            written.push(sub_out);
        }
    }
    Ok(())
}

fn port_file(
    src: &Path,
    out: &Path,
    module: &Module,
    rev: &str,
    rel_path: &str,
    fluent: &FluentResolver,
) -> Result<()> {
    let text =
        std::fs::read_to_string(src).with_context(|| format!("read source {}", src.display()))?;
    let mut parsed =
        syn::parse_file(&text).with_context(|| format!("parse {} as rust", src.display()))?;
    let stripped_test_items = strip_cfg_test_items(&mut parsed);
    let stripped_doc_attrs = strip_doc_attrs(&mut parsed);
    enforce_use_policy(&parsed, module, rel_path, fluent)?;

    // Fold i18n macros before the import rewrite so a resolved message
    // no longer needs its `use`, which apply_substitutions then drops.
    let folded = fluent.fold_file(&mut parsed, rel_path)?;

    // TM-INF-024: neutralise host-process env reads before emission. A
    // vendored library has no `ctx`, so an `std::env::var*` call left in
    // the body would let the host environment steer sandboxed scripts.
    let env_folded = fold_host_env(&mut parsed, module, rel_path)?;
    let exprs_rewritten = rewrite_exprs(&mut parsed, module)?;

    let body_text = if needs_rewrite(module)
        || stripped_test_items
        || stripped_doc_attrs
        || folded
        || env_folded
        || exprs_rewritten
    {
        apply_substitutions(&mut parsed, module, fluent)?;
        prettyplease::unparse(&parsed)
    } else {
        text
    };

    let banner = banner(rev, &module.name, rel_path);
    let body = format!("{banner}{body_text}");
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create parent dir {}", parent.display()))?;
    }
    std::fs::write(out, body).with_context(|| format!("write {}", out.display()))?;
    Ok(())
}

/// Applies the manifest's `expr_rewrites`, comparing expressions by tokens.
fn rewrite_exprs(file: &mut syn::File, module: &Module) -> Result<bool> {
    struct Rewriter {
        rules: Vec<(String, Expr)>,
        changed: bool,
    }
    impl VisitMut for Rewriter {
        fn visit_expr_mut(&mut self, expr: &mut Expr) {
            let tokens = expr.to_token_stream().to_string();
            if let Some((_, to)) = self.rules.iter().find(|(from, _)| *from == tokens) {
                *expr = to.clone();
                self.changed = true;
                return;
            }
            visit_mut::visit_expr_mut(self, expr);
        }
    }

    if module.expr_rewrites.is_empty() {
        return Ok(false);
    }
    let parse = |text: &str| {
        syn::parse_str::<Expr>(text).with_context(|| format!("parse expr_rewrites entry `{text}`"))
    };
    let rules = module
        .expr_rewrites
        .iter()
        .map(|r| Ok((parse(&r.from)?.to_token_stream().to_string(), parse(&r.to)?)))
        .collect::<Result<_>>()?;
    let mut rewriter = Rewriter {
        rules,
        changed: false,
    };
    rewriter.visit_file_mut(file);
    Ok(rewriter.changed)
}

/// Host-process env reads that must never survive into vendored code.
///
/// `vars`/`args` enumerate rather than look up a single name, so they
/// have no allow-list form: they always abort the port.
const ENV_READ_FNS: &[&str] = &["var", "var_os", "vars", "vars_os", "args", "args_os"];

/// TM-INF-024, module-mode half.
///
/// Args mode strips `Arg::env(...)` because clap would otherwise read
/// clap defaults from the host process. Module mode has the same hole
/// one level down: a vendored uucore body can call `std::env::var*`
/// directly. It has no `ctx`, so it cannot consult bashkit's virtual
/// env, and leaving the call in would let the *host* environment steer
/// sandboxed script behaviour (upstream added exactly this — a
/// `POSIXLY_CORRECT` probe in `format/argument.rs`).
///
/// Each name listed in the module's `host_env` folds to "unset", the
/// answer a sandbox with no host environment should give. Anything not
/// listed aborts the port, so a future upstream env read surfaces as a
/// loud drift failure instead of a silent boundary regression.
fn fold_host_env(file: &mut syn::File, module: &Module, rel_path: &str) -> Result<bool> {
    let mut folder = HostEnvFolder {
        allowed: &module.host_env,
        folded: false,
        errors: Vec::new(),
    };
    folder.visit_file_mut(file);
    if !folder.errors.is_empty() {
        bail!(
            "{}: host-process environment read in vendored module '{}'.\n\
             A vendored uucore body has no `ctx`, so it cannot consult bashkit's \
             virtual env — leaving the read in would let the host environment \
             steer sandboxed scripts (TM-INF-024).\n\
             Fold it to \"unset\" by adding the name to `host_env` in \
             `vendored.toml`, or stop vendoring the module.\n\n{}",
            rel_path,
            module.name,
            folder.errors.join("\n")
        );
    }
    Ok(folder.folded)
}

struct HostEnvFolder<'a> {
    allowed: &'a [String],
    folded: bool,
    errors: Vec<String>,
}

/// Returns the env-read function name for `std::env::<fn>` style paths.
///
/// Matches on the `env::<fn>` tail so both `std::env::var_os(..)` and
/// the `use std::env;` + `env::var_os(..)` spelling are caught.
fn env_read_fn(path: &syn::Path) -> Option<String> {
    let mut segs = path.segments.iter().rev();
    let last = segs.next()?.ident.to_string();
    if !ENV_READ_FNS.contains(&last.as_str()) {
        return None;
    }
    (segs.next()?.ident == "env").then_some(last)
}

impl VisitMut for HostEnvFolder<'_> {
    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        visit_mut::visit_expr_mut(self, expr);

        let Expr::Call(call) = &*expr else { return };
        let Expr::Path(func) = &*call.func else {
            return;
        };
        let Some(read_fn) = env_read_fn(&func.path) else {
            return;
        };

        // `vars`/`args` enumerate the whole environment; there is no
        // single name to allow-list, so they are always a policy error.
        let key = match call.args.first() {
            Some(Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            })) => Some(s.value()),
            _ => None,
        };

        match key {
            Some(k) if self.allowed.contains(&k) => {
                *expr = match read_fn.as_str() {
                    "var_os" => parse_quote!(::std::option::Option::<::std::ffi::OsString>::None),
                    "var" => {
                        parse_quote!(::core::result::Result::Err(
                            ::std::env::VarError::NotPresent
                        ))
                    }
                    other => {
                        self.errors.push(format!(
                            "  `env::{other}(\"{k}\")` cannot be folded — only \
                             `var` and `var_os` have an \"unset\" form"
                        ));
                        return;
                    }
                };
                self.folded = true;
            }
            Some(k) => self
                .errors
                .push(format!("  `env::{read_fn}(\"{k}\")` — not in `host_env`")),
            // `vars`/`args` enumerate the whole environment rather than
            // looking one name up, so there is nothing to allow-list.
            None if matches!(read_fn.as_str(), "vars" | "vars_os" | "args" | "args_os") => {
                self.errors.push(format!(
                    "  `env::{read_fn}()` — enumerates the host environment, \
                     no single name to allow-list"
                ))
            }
            None => self.errors.push(format!(
                "  `env::{read_fn}(...)` — non-literal key, cannot be allow-listed"
            )),
        }
    }

    fn visit_item_use_mut(&mut self, item: &mut ItemUse) {
        // `use std::env::var_os;` would let a later bare `var_os(..)`
        // call slip past the qualified-path match above.
        let mut path = Vec::new();
        collect_use_leaf_names(&item.tree, &mut path, &mut self.errors);
    }
}

/// Flags `use std::env::<read fn>` imports, which unqualify an env read.
fn collect_use_leaf_names(tree: &UseTree, path: &mut Vec<String>, errors: &mut Vec<String>) {
    match tree {
        UseTree::Path(p) => {
            path.push(p.ident.to_string());
            collect_use_leaf_names(&p.tree, path, errors);
            path.pop();
        }
        UseTree::Group(g) => {
            for t in &g.items {
                collect_use_leaf_names(t, path, errors);
            }
        }
        UseTree::Name(n) => {
            let name = n.ident.to_string();
            if path.last().map(String::as_str) == Some("env")
                && ENV_READ_FNS.contains(&name.as_str())
            {
                errors.push(format!(
                    "  `use {}::{name};` — import it qualified (`env::{name}`) \
                     so the port can fold it",
                    path.join("::")
                ));
            }
        }
        UseTree::Rename(r) => {
            let name = r.ident.to_string();
            if path.last().map(String::as_str) == Some("env")
                && ENV_READ_FNS.contains(&name.as_str())
            {
                errors.push(format!(
                    "  `use {}::{name} as {};` — renamed env read cannot be folded",
                    path.join("::"),
                    r.rename
                ));
            }
        }
        UseTree::Glob(_) => {
            if path.last().map(String::as_str) == Some("env") {
                errors.push(format!("  `use {}::*;` — glob over `env`", path.join("::")));
            }
        }
    }
}

fn needs_rewrite(module: &Module) -> bool {
    module
        .substitutions
        .iter()
        .any(|s| matches!(s.action, Action::ReplaceWith | Action::Inline))
}

fn strip_cfg_test_items(file: &mut syn::File) -> bool {
    let before = file.items.len();
    file.items.retain(|item| !has_cfg_test(item));
    before != file.items.len()
}

fn has_cfg_test(item: &Item) -> bool {
    item_attrs(item).iter().any(|attr| {
        attr.path().is_ident("cfg") && attr.meta.to_token_stream().to_string().contains("test")
    })
}

fn strip_doc_attrs(file: &mut syn::File) -> bool {
    let mut stripped = false;
    for item in &mut file.items {
        if let Some(attrs) = item_attrs_mut(item) {
            let before = attrs.len();
            attrs.retain(|attr| !attr.path().is_ident("doc"));
            stripped |= before != attrs.len();
        }
    }
    stripped
}

fn item_attrs(item: &Item) -> &[syn::Attribute] {
    match item {
        Item::Const(i) => &i.attrs,
        Item::Enum(i) => &i.attrs,
        Item::ExternCrate(i) => &i.attrs,
        Item::Fn(i) => &i.attrs,
        Item::ForeignMod(i) => &i.attrs,
        Item::Impl(i) => &i.attrs,
        Item::Macro(i) => &i.attrs,
        Item::Mod(i) => &i.attrs,
        Item::Static(i) => &i.attrs,
        Item::Struct(i) => &i.attrs,
        Item::Trait(i) => &i.attrs,
        Item::TraitAlias(i) => &i.attrs,
        Item::Type(i) => &i.attrs,
        Item::Union(i) => &i.attrs,
        Item::Use(i) => &i.attrs,
        Item::Verbatim(_) => &[],
        _ => &[],
    }
}

fn item_attrs_mut(item: &mut Item) -> Option<&mut Vec<syn::Attribute>> {
    match item {
        Item::Const(i) => Some(&mut i.attrs),
        Item::Enum(i) => Some(&mut i.attrs),
        Item::ExternCrate(i) => Some(&mut i.attrs),
        Item::Fn(i) => Some(&mut i.attrs),
        Item::ForeignMod(i) => Some(&mut i.attrs),
        Item::Impl(i) => Some(&mut i.attrs),
        Item::Macro(i) => Some(&mut i.attrs),
        Item::Mod(i) => Some(&mut i.attrs),
        Item::Static(i) => Some(&mut i.attrs),
        Item::Struct(i) => Some(&mut i.attrs),
        Item::Trait(i) => Some(&mut i.attrs),
        Item::TraitAlias(i) => Some(&mut i.attrs),
        Item::Type(i) => Some(&mut i.attrs),
        Item::Union(i) => Some(&mut i.attrs),
        Item::Use(i) => Some(&mut i.attrs),
        Item::Verbatim(_) => None,
        _ => None,
    }
}

fn port_inlined(
    uutils_dir: &Path,
    module: &Module,
    rev: &str,
    out_base: &Path,
    fluent: &FluentResolver,
    written: &mut Vec<PathBuf>,
) -> Result<()> {
    for sub in &module.substitutions {
        if sub.action != Action::Inline {
            continue;
        }
        let inline_source = sub.inline_source.as_ref().ok_or_else(|| {
            anyhow!(
                "manifest substitution prefix '{}' has action 'inline' but no 'inline_source' field",
                sub.prefix
            )
        })?;
        let src = uutils_dir.join(inline_source);
        if !src.exists() {
            bail!(
                "inline_source path does not exist: {} (uutils dir: {})",
                src.display(),
                uutils_dir.display()
            );
        }
        let inline_target = inline_target_path(sub)?;
        let out = out_base.join(&inline_target);

        // Each inlined file gets the same enforce + rewrite treatment as
        // the primary module so transitive uucore references either
        // substitute or surface explicitly.
        port_file(&src, &out, module, rev, inline_source, fluent)?;
        written.push(out);
    }
    Ok(())
}

/// Where on disk the inlined file lands. By default, derive from the
/// substitution prefix's leaf segment (e.g. `crate::extendedbigdecimal`
/// → `extendedbigdecimal.rs`). Manifest stanzas may override the
/// derived path in the future via a new field; today we infer.
fn inline_target_path(sub: &Substitution) -> Result<String> {
    let leaf = sub
        .prefix
        .rsplit("::")
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow!(
                "inline substitution prefix '{}' has no leaf segment",
                sub.prefix
            )
        })?;
    Ok(format!("{leaf}.rs"))
}

fn banner(rev: &str, module_name: &str, rel_path: &str) -> String {
    format!(
        "// GENERATED by bashkit-coreutils-port. DO NOT EDIT.\n\
         //\n\
         // Source: uutils/coreutils@{rev} {rel_path}\n\
         // Regenerate: cargo run -p bashkit-coreutils-port -- port-module <UUTILS_DIR> {module_name} <REV>\n\
         //\n\
         // Original uutils licensed MIT; see THIRD_PARTY_LICENSES.\n\n",
    )
}

/// Walk top-level `use` items, flatten use-trees into individual paths,
/// and enforce the manifest's substitution policy on every internal
/// reference. Returns Err with a human-readable message at the first
/// violation.
fn enforce_use_policy(
    file: &syn::File,
    module: &Module,
    rel_path: &str,
    fluent: &FluentResolver,
) -> Result<()> {
    let mut paths = Vec::new();
    for item in &file.items {
        if let Item::Use(u) = item {
            collect_paths(&u.tree, &mut Vec::new(), &mut paths);
        }
    }

    for path in &paths {
        // An explicit `action = "fluent"` stanza opts one i18n macro into
        // port-time resolution, so it clears the blanket i18n rejection
        // below. Importing the Fluent crate itself never does: that is a
        // runtime dependency, not a message lookup.
        if fluent.owns_path(path, module) {
            continue;
        }

        // Fluent boundary: any direct fluent:: import, or uucore::translate
        // (Fluent is uucore's i18n surface). Hard error: vendoring i18n is
        // not safely doable without code changes.
        if path.first().map(String::as_str) == Some("fluent") {
            bail!(
                "unresolved import: '{}' in {}: module is not safely vendorable without code changes (Fluent runtime is not vendored)",
                path.join("::"),
                rel_path
            );
        }
        if path.starts_with(&["uucore".to_string(), "translate".to_string()])
            || path.starts_with(&["uucore".to_string(), "i18n".to_string()])
        {
            bail!(
                "unresolved import: '{}' in {}: i18n surface is not vendorable (translate!/Fluent require runtime infrastructure not present in bashkit)",
                path.join("::"),
                rel_path
            );
        }

        // External or module-local relative paths pass through. Anything not
        // rooted at uucore/crate is assumed to be a published crate
        // (std, bigdecimal, …) or a `self`/`super` reference within the
        // vendored tree.
        if !is_internal(path) {
            continue;
        }

        // Internal: must match a substitution.
        match find_match(path, &module.substitutions) {
            None => bail!(
                "unresolved import: '{}' in {}: declare a [[modules.substitutions]] stanza in vendored.toml",
                path.join("::"),
                rel_path
            ),
            Some(s) => match s.action {
                Action::Error => bail!(
                    "import '{}' in {} forbidden by manifest substitution rule (prefix '{}', action 'error')",
                    path.join("::"),
                    rel_path,
                    s.prefix
                ),
                Action::ReplaceWith => {
                    if s.target.is_none() {
                        bail!(
                            "manifest substitution prefix '{}' has action 'replace_with' but no 'target' field",
                            s.prefix
                        );
                    }
                }
                Action::Inline => {
                    if s.inline_source.is_none() {
                        bail!(
                            "manifest substitution prefix '{}' has action 'inline' but no 'inline_source' field",
                            s.prefix
                        );
                    }
                }
                // Reached only when the resolver declined the path (an
                // `is_enabled()` resolver claims it above). Field
                // validation lives in `FluentResolver::build`.
                Action::Fluent => {}
            },
        }
    }
    Ok(())
}

/// Apply `replace_with` and `inline` substitutions across all top-level
/// `use` items.
///
/// Strategy: flatten each use tree into its leaf paths (with optional
/// renames), apply matching substitutions, then re-emit one `use` item
/// per leaf. Use groups (`use a::{b, c}`) are flattened — semantically
/// equivalent, but easier to rewrite without losing the formatting that
/// was going to be re-pretty-printed anyway.
///
/// Substitution rules:
/// - `replace_with`: when a leaf's path starts with `s.prefix`, the
///   matched prefix is replaced with `s.target`. If the rewritten
///   path's final segment differs from the original, an `as` rename
///   preserves call-site references (e.g. `use crate::error::Error as
///   UError;`).
/// - `inline`: the inlined file lives next to the module's `out` dir,
///   so the path is rewritten to point at it via
///   `crate::builtins::generated::<leaf>`. The leaf identifier in the
///   use is preserved.
fn apply_substitutions(
    file: &mut syn::File,
    module: &Module,
    fluent: &FluentResolver,
) -> Result<()> {
    let mut new_items: Vec<Item> = Vec::with_capacity(file.items.len());
    for item in file.items.drain(..) {
        match item {
            Item::Use(u) => {
                let mut leaves: Vec<UseLeaf> = Vec::new();
                collect_leaves(&u.tree, &mut Vec::new(), &mut leaves);
                if leaves.is_empty() {
                    new_items.push(Item::Use(u));
                    continue;
                }
                for leaf in leaves {
                    // A folded i18n macro has no runtime existence, so its
                    // import must go too — keeping it would emit a `use`
                    // of a uucore macro bashkit does not have.
                    if fluent.owns_path(&leaf_full_path(&leaf), module) {
                        continue;
                    }
                    let rewritten = rewrite_leaf(leaf, &module.substitutions)?;
                    new_items.push(Item::Use(build_item_use(&u, rewritten)));
                }
            }
            other => new_items.push(other),
        }
    }
    file.items = new_items;
    Ok(())
}

#[derive(Clone, Debug)]
struct UseLeaf {
    /// Path segments excluding the final identifier (which becomes the
    /// imported name or the source for a glob).
    path: Vec<String>,
    /// Final segment: either an imported identifier or `*` for glob.
    /// `Glob` is represented as `path = full path` and `tail = Glob`.
    tail: LeafTail,
}

#[derive(Clone, Debug)]
enum LeafTail {
    /// `use a::b::c;` or `use a::b::c as d;` — `name` is the source
    /// segment (`c`), `alias` is `d` (or None if no rename).
    Name { name: String, alias: Option<String> },
    /// `use a::b::*;`
    Glob,
}

fn collect_leaves(tree: &UseTree, prefix: &mut Vec<String>, out: &mut Vec<UseLeaf>) {
    match tree {
        UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            collect_leaves(&p.tree, prefix, out);
            prefix.pop();
        }
        UseTree::Name(n) => {
            out.push(UseLeaf {
                path: prefix.clone(),
                tail: LeafTail::Name {
                    name: n.ident.to_string(),
                    alias: None,
                },
            });
        }
        UseTree::Rename(r) => {
            out.push(UseLeaf {
                path: prefix.clone(),
                tail: LeafTail::Name {
                    name: r.ident.to_string(),
                    alias: Some(r.rename.to_string()),
                },
            });
        }
        UseTree::Glob(_) => {
            out.push(UseLeaf {
                path: prefix.clone(),
                tail: LeafTail::Glob,
            });
        }
        UseTree::Group(g) => {
            for t in &g.items {
                collect_leaves(t, prefix, out);
            }
        }
    }
}

/// The import path a leaf denotes: `path + [name]` for a named import,
/// bare `path` for a glob or a `self` re-export.
fn leaf_full_path(leaf: &UseLeaf) -> Vec<String> {
    let mut full = leaf.path.clone();
    if let LeafTail::Name { ref name, .. } = leaf.tail
        && name != "self"
    {
        full.push(name.clone());
    }
    full
}

fn rewrite_leaf(leaf: UseLeaf, subs: &[Substitution]) -> Result<UseLeaf> {
    let full = leaf_full_path(&leaf);

    let Some(sub) = find_rewriting_match(&full, subs) else {
        return Ok(leaf);
    };

    let target_segs: Vec<String> = match sub.action {
        Action::ReplaceWith => {
            let target = sub
                .target
                .as_ref()
                .expect("validated in enforce_use_policy");
            let segs: Vec<String> = target.split("::").map(String::from).collect();
            if segs.is_empty() {
                bail!(
                    "manifest substitution prefix '{}' has empty target",
                    sub.prefix
                );
            }
            segs
        }
        Action::Inline => {
            // Inlined files are siblings under `builtins::generated`.
            // Use an absolute crate path so references work from both the
            // primary module root and any nested submodules.
            let leaf_seg = sub
                .prefix
                .rsplit("::")
                .next()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("inline prefix '{}' has no leaf segment", sub.prefix))?;
            vec![
                "crate".to_string(),
                "builtins".to_string(),
                "generated".to_string(),
                leaf_seg.to_string(),
            ]
        }
        Action::Error => unreachable!("error action does not reach the rewriter"),
        Action::Fluent => unreachable!("fluent-owned imports are dropped before rewriting"),
    };

    // Replace the matched prefix with the target. The unmatched suffix
    // is preserved.
    let prefix_len = sub.prefix.split("::").count();
    let suffix = &full[prefix_len..];
    let mut rewritten_full: Vec<String> = target_segs;
    rewritten_full.extend_from_slice(suffix);

    // Split rewritten_full back into (path, tail). For glob preservation,
    // we keep the original tail kind.
    match leaf.tail {
        LeafTail::Glob => Ok(UseLeaf {
            path: rewritten_full,
            tail: LeafTail::Glob,
        }),
        LeafTail::Name {
            name: orig_name,
            alias: orig_alias,
        } => {
            if orig_name == "self" {
                return Ok(UseLeaf {
                    path: rewritten_full,
                    tail: LeafTail::Name {
                        name: orig_name,
                        alias: orig_alias,
                    },
                });
            }
            // Final segment of rewritten_full is the new imported ident.
            let new_name = rewritten_full
                .pop()
                .ok_or_else(|| anyhow!("rewritten path is empty for prefix '{}'", sub.prefix))?;

            // Preserve the original call-site name. If the user already
            // had `as alias`, keep it. Otherwise, if rewriting changed
            // the last segment, alias to the original name.
            let alias = match orig_alias {
                Some(a) => Some(a),
                None if new_name != orig_name => Some(orig_name),
                None => None,
            };

            Ok(UseLeaf {
                path: rewritten_full,
                tail: LeafTail::Name {
                    name: new_name,
                    alias,
                },
            })
        }
    }
}

fn find_rewriting_match<'a>(path: &[String], subs: &'a [Substitution]) -> Option<&'a Substitution> {
    subs.iter()
        .filter(|s| matches!(s.action, Action::ReplaceWith | Action::Inline))
        .find(|s| {
            let segs: Vec<&str> = s.prefix.split("::").collect();
            path.len() >= segs.len() && path.iter().zip(&segs).all(|(a, b)| a == b)
        })
}

fn build_item_use(template: &ItemUse, leaf: UseLeaf) -> ItemUse {
    let tree = build_use_tree(&leaf);
    ItemUse {
        attrs: template.attrs.clone(),
        vis: template.vis.clone(),
        use_token: template.use_token,
        leading_colon: template.leading_colon,
        tree,
        semi_token: template.semi_token,
    }
}

fn build_use_tree(leaf: &UseLeaf) -> UseTree {
    if let LeafTail::Name { name, alias } = &leaf.tail
        && name == "self"
        && let Some((import_name, parent)) = leaf.path.split_last()
    {
        let normalized = UseLeaf {
            path: parent.to_vec(),
            tail: LeafTail::Name {
                name: import_name.clone(),
                alias: alias.clone(),
            },
        };
        return build_use_tree(&normalized);
    }

    let inner = match &leaf.tail {
        LeafTail::Name { name, alias } => {
            let ident = Ident::new(name, Span::call_site());
            match alias {
                Some(rename) => UseTree::Rename(syn::UseRename {
                    ident,
                    as_token: syn::Token![as](Span::call_site()),
                    rename: Ident::new(rename, Span::call_site()),
                }),
                None => UseTree::Name(syn::UseName { ident }),
            }
        }
        LeafTail::Glob => UseTree::Glob(syn::UseGlob {
            star_token: syn::Token![*](Span::call_site()),
        }),
    };

    leaf.path.iter().rev().fold(inner, |acc, seg| {
        UseTree::Path(syn::UsePath {
            ident: Ident::new(seg, Span::call_site()),
            colon2_token: syn::Token![::](Span::call_site()),
            tree: Box::new(acc),
        })
    })
}

/// Port-time resolver for uucore's `translate!()` family.
///
/// Decision: bashkit resolves Fluent at *port* time, never at runtime.
/// uucore looks messages up in a locale bundle; bashkit ships no bundle
/// and links no Fluent, so every opted-in macro invocation folds to a
/// `String` literal (or a `format!` when the message has `{ $var }`
/// slots) against the `en-US` message files named by the manifest.
///
/// `translate!` and `translate_text!` fold identically. Upstream splits
/// them only so Fluent can wrap interpolated user text in Unicode bidi
/// isolate characters; rendering literally at port time skips that and
/// yields the plain byte-for-byte GNU text bashkit's differential tests
/// compare against.
///
/// Anything whose rendering depends on runtime locale data (selectors,
/// plurals, term references) or whose key is not a literal aborts the
/// port. Wrong user-visible text baked into generated code is worse than
/// a failed regeneration.
struct FluentResolver {
    /// Macro leaf idents opted in via `action = "fluent"` stanzas.
    macros: BTreeSet<String>,
    messages: HashMap<String, String>,
}

/// One file's folding pass. Borrows the resolver's message tables and
/// accumulates per-file diagnostics so every problem in a file surfaces
/// together instead of one regeneration round-trip at a time.
struct FluentPass<'a> {
    resolver: &'a FluentResolver,
    errors: Vec<String>,
}

impl FluentResolver {
    /// Build from the module's `fluent` substitutions. Message files are
    /// merged in declaration order, mirroring uucore resolving every key
    /// against one bundle.
    fn build(uutils_dir: &Path, module: &Module) -> Result<Self> {
        let mut macros = BTreeSet::new();
        let mut messages = HashMap::new();

        for sub in &module.substitutions {
            if sub.action != Action::Fluent {
                continue;
            }
            let leaf = sub
                .prefix
                .rsplit("::")
                .next()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    anyhow!(
                        "manifest substitution prefix '{}' has action 'fluent' but no leaf segment \
                         to name the macro",
                        sub.prefix
                    )
                })?;
            if sub.ftl_sources.is_empty() {
                bail!(
                    "manifest substitution prefix '{}' has action 'fluent' but no 'ftl_sources' field",
                    sub.prefix
                );
            }
            macros.insert(leaf.to_string());

            for rel in &sub.ftl_sources {
                let path = uutils_dir.join(rel);
                let text = std::fs::read_to_string(&path).with_context(|| {
                    format!(
                        "read ftl source {} for substitution prefix '{}'",
                        path.display(),
                        sub.prefix
                    )
                })?;
                messages.extend(parse_ftl(&text));
            }
        }

        Ok(Self { macros, messages })
    }

    fn is_enabled(&self) -> bool {
        !self.macros.is_empty()
    }

    /// True when this use-path names an opted-in i18n macro, so
    /// [`enforce_use_policy`] lets it through and [`apply_substitutions`]
    /// drops the now-unused `use` item.
    fn owns_path(&self, path: &[String], module: &Module) -> bool {
        self.is_enabled()
            && find_match(path, &module.substitutions).is_some_and(|s| s.action == Action::Fluent)
    }

    /// Fold every opted-in macro invocation in `file`. Returns whether
    /// the AST changed (which forces re-emission through prettyplease).
    fn fold_file(&self, file: &mut syn::File, rel_path: &str) -> Result<bool> {
        if !self.is_enabled() {
            return Ok(false);
        }
        let mut pass = FluentPass {
            resolver: self,
            errors: Vec::new(),
        };
        pass.visit_file_mut(file);
        if !pass.errors.is_empty() {
            bail!(
                "unresolved i18n in {}:\n  - {}",
                rel_path,
                pass.errors.join("\n  - ")
            );
        }
        Ok(true)
    }
}

impl FluentPass<'_> {
    /// Fold one macro invocation, named by its leaf ident and argument
    /// tokens. Returns `None` for macros this resolver does not own
    /// (left untouched), recording an error when a known i18n macro is
    /// reached that no stanza opted in.
    ///
    /// Yields raw tokens rather than an [`Expr`] because the same
    /// folding serves attribute positions, where the rendered call can
    /// carry thiserror's `.0` field shorthand (see [`Self::fold_tokens`]).
    fn fold_invocation(&mut self, leaf: &str, tokens: TokenStream) -> Option<TokenStream> {
        if !self.resolver.macros.contains(leaf) {
            // Catch fully-qualified `uucore::translate!(…)` calls that no
            // `use` item declared, so enforce_use_policy's import-level
            // gate cannot be side-stepped.
            if leaf.starts_with("translate") {
                self.errors.push(format!(
                    "i18n macro '{leaf}!' is invoked but no [[modules.substitutions]] stanza with \
                     action 'fluent' opts it in"
                ));
            }
            return None;
        }

        let call: TranslateCall = match syn::parse2(tokens) {
            Ok(c) => c,
            Err(e) => {
                self.errors.push(format!(
                    "'{leaf}!' invocation is not the supported \
                     `\"key\"[, \"var\" => expr]*` shape: {e}"
                ));
                return None;
            }
        };

        let key = call.key.value();
        let Some(body) = self.resolver.messages.get(&key) else {
            self.errors.push(format!(
                "no message for '{leaf}!(\"{key}\")' in any ftl_sources file"
            ));
            return None;
        };

        let segments = match parse_pattern(body) {
            Ok(s) => s,
            Err(e) => {
                self.errors.push(format!("message '{key}': {e}"));
                return None;
            }
        };

        match self.render(&key, &segments, &call) {
            Ok(expr) => Some(expr),
            Err(msg) => {
                self.errors.push(msg);
                None
            }
        }
    }

    /// Turn resolved segments plus the call's arguments into either a
    /// `String::from("…")` or a `format!("…", …)`.
    fn render(
        &self,
        key: &str,
        segments: &[Segment],
        call: &TranslateCall,
    ) -> Result<TokenStream, String> {
        // Two renderings of the same message: `plain` is the literal text
        // (correct for `String::from`), `fmt` escapes braces because
        // `format!` reads them as its own syntax. Escaping unconditionally
        // would turn a brace-bearing message with no slots into `{{`.
        let mut plain = String::new();
        let mut fmt = String::new();
        let mut exprs: Vec<&TokenStream> = Vec::new();
        let mut used: BTreeSet<&str> = BTreeSet::new();

        for segment in segments {
            match segment {
                Segment::Text(t) => {
                    plain.push_str(t);
                    fmt.push_str(&t.replace('{', "{{").replace('}', "}}"));
                }
                Segment::Placeable(name) => {
                    let Some(expr) = call.arg(name) else {
                        return Err(format!(
                            "message '{key}' interpolates '{{ ${name} }}' but the invocation \
                             passes no '{name}' argument"
                        ));
                    };
                    used.insert(name.as_str());
                    exprs.push(expr);
                    fmt.push_str("{}");
                }
            }
        }

        let unused: Vec<&str> = call
            .args
            .iter()
            .map(|(n, _)| n.as_str())
            .filter(|n| !used.contains(n))
            .collect();
        if !unused.is_empty() {
            return Err(format!(
                "invocation for message '{key}' passes argument(s) {unused:?} that the message \
                 does not interpolate — the ported text would silently drop them"
            ));
        }

        if exprs.is_empty() {
            let lit = LitStr::new(&plain, Span::call_site());
            Ok(quote!(::std::string::String::from(#lit)))
        } else {
            let lit = LitStr::new(&fmt, Span::call_site());
            Ok(quote!(::std::format!(#lit, #(#exprs),*)))
        }
    }

    /// Fold every opted-in i18n macro invocation inside a raw token
    /// stream, recursing through delimited groups.
    ///
    /// Attribute tokens are not expressions, so the [`VisitMut`] walk
    /// never reaches them. uutils renders `FormatError` through
    /// thiserror attributes (`#[error("{}", translate!("k"))]`), whose
    /// arguments additionally use thiserror's `.0` field shorthand —
    /// which tokenizes but is not valid expression syntax. Both reasons
    /// rule out the expression path, so this walks token trees directly.
    fn fold_tokens(&mut self, tokens: TokenStream) -> TokenStream {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        let mut out = TokenStream::new();
        let mut i = 0;
        while i < trees.len() {
            if let TokenTree::Ident(ident) = &trees[i]
                && let Some(TokenTree::Punct(bang)) = trees.get(i + 1)
                && bang.as_char() == '!'
                && let Some(TokenTree::Group(group)) = trees.get(i + 2)
            {
                let leaf = ident.to_string();
                if self.resolver.macros.contains(&leaf) || leaf.starts_with("translate") {
                    // Replacing only the leaf of a qualified
                    // `uucore::translate!(…)` would leave the `uucore ::`
                    // prefix stranded in front of the folded literal, so
                    // reject it instead of emitting broken code.
                    let qualified =
                        i > 0 && matches!(&trees[i - 1], TokenTree::Punct(p) if p.as_char() == ':');
                    if qualified {
                        self.errors.push(format!(
                            "qualified '{leaf}!' invocation in attribute position is not \
                             supported; import the macro and invoke it unqualified"
                        ));
                    } else if let Some(folded) = self.fold_invocation(&leaf, group.stream()) {
                        out.extend(folded);
                        i += 3;
                        continue;
                    }
                }
            }
            match &trees[i] {
                TokenTree::Group(group) => {
                    let mut replacement =
                        Group::new(group.delimiter(), self.fold_tokens(group.stream()));
                    replacement.set_span(group.span());
                    out.extend(std::iter::once(TokenTree::Group(replacement)));
                }
                other => out.extend(std::iter::once(other.clone())),
            }
            i += 1;
        }
        out
    }
}

/// `"key"` or `"key", "var" => expr, "var2" => expr2`.
///
/// Argument values are kept as raw tokens, not parsed as [`Expr`]:
/// inside a thiserror `#[error(...)]` attribute uutils writes field
/// shorthands such as `String::from_utf8_lossy(.0)`, which tokenize but
/// are not valid expression syntax. Folding never inspects a value, it
/// only interpolates it, so tokens are enough.
struct TranslateCall {
    key: LitStr,
    args: Vec<(String, TokenStream)>,
}

impl TranslateCall {
    fn arg(&self, name: &str) -> Option<&TokenStream> {
        self.args.iter().find(|(n, _)| n == name).map(|(_, e)| e)
    }
}

impl syn::parse::Parse for TranslateCall {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let key: LitStr = input.parse()?;
        let mut args = Vec::new();
        while !input.is_empty() {
            input.parse::<syn::Token![,]>()?;
            if input.is_empty() {
                break; // trailing comma
            }
            let name: LitStr = input.parse()?;
            input.parse::<syn::Token![=>]>()?;
            // Take token trees up to the next top-level comma. A comma
            // nested inside parentheses sits in a `Group`, so it is not
            // seen here and cannot split an argument early.
            let mut value = TokenStream::new();
            while !input.is_empty() && !input.peek(syn::Token![,]) {
                let tt: TokenTree = input.parse()?;
                value.extend(std::iter::once(tt));
            }
            if value.is_empty() {
                return Err(input.error("missing value after `=>`"));
            }
            args.push((name.value(), value));
        }
        Ok(Self { key, args })
    }
}

impl VisitMut for FluentPass<'_> {
    fn visit_expr_mut(&mut self, node: &mut Expr) {
        // Recurse first so nested invocations (an argument that is itself
        // a translate!) resolve before the outer one reads it.
        visit_mut::visit_expr_mut(self, node);
        if let Expr::Macro(m) = node
            && let Some(leaf) = m.mac.path.segments.last().map(|s| s.ident.to_string())
            && let Some(folded) = self.fold_invocation(&leaf, m.mac.tokens.clone())
        {
            match syn::parse2::<Expr>(folded.clone()) {
                Ok(replacement) => *node = replacement,
                // Only reachable if an argument used syntax that is
                // valid in an attribute but not in an expression; the
                // call site, not the renderer, is then at fault.
                Err(e) => self.errors.push(format!(
                    "'{leaf}!' in expression position folded to tokens that are not a valid \
                     expression ({e}): {folded}"
                )),
            }
        }
    }

    fn visit_attribute_mut(&mut self, node: &mut syn::Attribute) {
        visit_mut::visit_attribute_mut(self, node);
        if let syn::Meta::List(list) = &mut node.meta {
            list.tokens = self.fold_tokens(list.tokens.clone());
        }
    }
}

fn is_internal(path: &[String]) -> bool {
    matches!(path.first().map(String::as_str), Some("uucore" | "crate"))
}

fn find_match<'a>(path: &[String], subs: &'a [Substitution]) -> Option<&'a Substitution> {
    subs.iter().find(|s| {
        let segs: Vec<&str> = s.prefix.split("::").collect();
        path.len() >= segs.len() && path.iter().zip(&segs).all(|(a, b)| a == b)
    })
}

fn collect_paths(tree: &UseTree, prefix: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    match tree {
        UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            collect_paths(&p.tree, prefix, out);
            prefix.pop();
        }
        UseTree::Name(n) => {
            let mut path = prefix.clone();
            path.push(n.ident.to_string());
            out.push(path);
        }
        UseTree::Rename(r) => {
            let mut path = prefix.clone();
            path.push(r.ident.to_string());
            out.push(path);
        }
        UseTree::Glob(_) => {
            let mut path = prefix.clone();
            path.push("*".into());
            out.push(path);
        }
        UseTree::Group(g) => {
            for t in &g.items {
                collect_paths(t, prefix, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// Build a minimal vendored.toml + uutils tree under a tempdir and
    /// return (uutils_dir, manifest_path, out_base).
    fn fixture(manifest: &str, files: &[(&str, &str)]) -> (TempDir, PathBuf, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let uutils = tmp.path().join("uutils");
        let manifest_path = tmp.path().join("vendored.toml");
        let out = tmp.path().join("out");
        for (rel, content) in files {
            let path = uutils.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        fs::create_dir_all(&out).unwrap();
        fs::write(&manifest_path, manifest).unwrap();
        (tmp, uutils, manifest_path, out)
    }

    #[test]
    fn happy_path_external_imports_only() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"
"#,
            &[(
                "lib/demo.rs",
                "use std::collections::HashMap;\nuse bigdecimal::BigDecimal;\npub fn x() {}\n",
            )],
        );
        let written = run(&uutils, "demo", "abc123", &manifest, &out).unwrap();
        assert_eq!(written.len(), 1);
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(body.starts_with("// GENERATED by bashkit-coreutils-port"));
        assert!(body.contains("uutils/coreutils@abc123"));
        assert!(body.contains("use std::collections::HashMap;"));
        assert!(body.contains("pub fn x() {}"));
    }

    /// TM-INF-024: an env read the manifest has not opted into must
    /// abort the port, not get vendored into the sandbox.
    #[test]
    fn unlisted_host_env_read_hard_errors() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"
"#,
            &[(
                "lib/demo.rs",
                "pub fn x() -> bool { std::env::var_os(\"POSIXLY_CORRECT\").is_none() }\n",
            )],
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("host-process environment read"), "got: {msg}");
        assert!(msg.contains("POSIXLY_CORRECT"), "got: {msg}");
    }

    /// An allow-listed name folds to "unset" — the answer a sandbox with
    /// no host environment should give — and the read is gone.
    #[test]
    fn listed_host_env_read_folds_to_unset() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"
host_env = ["POSIXLY_CORRECT"]
"#,
            &[(
                "lib/demo.rs",
                "pub fn x() -> bool { std::env::var_os(\"POSIXLY_CORRECT\").is_none() }\n",
            )],
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(!body.contains("env::var_os"), "read survived: {body}");
        assert!(
            body.contains("Option::<::std::ffi::OsString>::None"),
            "{body}"
        );
    }

    /// `env::vars()` enumerates rather than looking up one name, so it
    /// has no "unset" form and is rejected even when listed.
    #[test]
    fn env_enumeration_is_always_rejected() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"
host_env = ["POSIXLY_CORRECT"]
"#,
            &[("lib/demo.rs", "pub fn x() { let _ = std::env::vars(); }\n")],
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        assert!(
            format!("{err:#}").contains("enumerates the host environment"),
            "got: {err:#}"
        );
    }

    /// Importing the read unqualified would dodge the call-site match,
    /// so the import itself is rejected.
    #[test]
    fn unqualified_env_import_hard_errors() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"
host_env = ["POSIXLY_CORRECT"]
"#,
            &[(
                "lib/demo.rs",
                "use std::env::var_os;\npub fn x() -> bool { var_os(\"POSIXLY_CORRECT\").is_none() }\n",
            )],
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        assert!(
            format!("{err:#}").contains("import it qualified"),
            "got: {err:#}"
        );
    }

    /// Upstream renders `FormatError` through thiserror attributes, so
    /// the i18n macros sit in attribute token streams rather than
    /// expressions — including thiserror's `.0` field shorthand, which
    /// tokenizes but is not valid expression syntax.
    #[test]
    fn fluent_folds_inside_thiserror_error_attributes() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "crate::translate"
action = "fluent"
ftl_sources = ["locales/en-US.ftl"]

[[modules.substitutions]]
prefix = "crate::translate_text"
action = "fluent"
ftl_sources = ["locales/en-US.ftl"]
"#,
            &[
                (
                    "locales/en-US.ftl",
                    "demo-plain = nothing left to read\ndemo-slot = bad spec { $spec } here\n",
                ),
                (
                    "lib/demo.rs",
                    r#"
use crate::{translate, translate_text};

#[derive(Debug, thiserror::Error)]
pub enum DemoError {
    #[error("{}", translate!("demo-plain"))]
    Plain,
    #[error("{}", translate_text!("demo-slot", "spec" => String::from_utf8_lossy(.0)))]
    Slot(Vec<u8>),
}
"#,
                ),
            ],
        );

        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(!body.contains("translate!"), "unfolded macro: {body}");
        assert!(!body.contains("translate_text!"), "unfolded macro: {body}");
        assert!(
            body.contains(r#"::std::string::String::from("nothing left to read")"#),
            "{body}"
        );
        // The `.0` shorthand has to survive verbatim for thiserror to
        // bind it to the field.
        assert!(
            body.contains(r#"::std::format!("bad spec {} here", String::from_utf8_lossy(.0))"#),
            "{body}"
        );
        // The import the stanza owns is still dropped.
        assert!(!body.contains("use crate::translate"), "{body}");
    }

    /// Only the macro's leaf ident is replaced, so a qualified call in
    /// attribute position would strand its `uucore ::` prefix in front
    /// of the folded literal. Reject rather than emit broken code.
    #[test]
    fn qualified_fluent_macro_in_attribute_hard_errors() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "crate::translate"
action = "fluent"
ftl_sources = ["locales/en-US.ftl"]
"#,
            &[
                ("locales/en-US.ftl", "demo-plain = nope\n"),
                (
                    "lib/demo.rs",
                    r#"
#[derive(Debug, thiserror::Error)]
pub enum DemoError {
    #[error("{}", uucore::translate!("demo-plain"))]
    Plain,
}
"#,
                ),
            ],
        );

        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("qualified 'translate!' invocation in attribute position"),
            "got: {msg}"
        );
    }

    /// An i18n macro in attribute position that no stanza opted in has
    /// to fail the port, exactly as in expression position — otherwise
    /// the attribute path would be a hole in the Fluent boundary.
    #[test]
    fn unopted_fluent_macro_in_attribute_hard_errors() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "crate::translate"
action = "fluent"
ftl_sources = ["locales/en-US.ftl"]
"#,
            &[
                ("locales/en-US.ftl", "demo-plain = nope\n"),
                (
                    "lib/demo.rs",
                    r#"
#[derive(Debug, thiserror::Error)]
pub enum DemoError {
    #[error("{}", translate_text!("demo-plain", "x" => .0))]
    Plain(String),
}
"#,
                ),
            ],
        );

        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("translate_text!") && msg.contains("action 'fluent'"),
            "got: {msg}"
        );
    }

    #[test]
    fn fluent_import_hard_errors() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"
"#,
            &[("lib/demo.rs", "use fluent::FluentBundle;\n")],
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("not safely vendorable"), "got: {msg}");
    }

    #[test]
    fn uucore_translate_hard_errors() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"
"#,
            &[("lib/demo.rs", "use uucore::translate;\n")],
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("i18n surface"), "got: {msg}");
    }

    #[test]
    fn unresolved_uucore_import_errors() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"
"#,
            &[("lib/demo.rs", "use uucore::error::UError;\n")],
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("unresolved import"), "got: {msg}");
        assert!(msg.contains("vendored.toml"), "got: {msg}");
    }

    #[test]
    fn error_action_aborts_port() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "uucore::error::UError"
action = "error"
"#,
            &[("lib/demo.rs", "use uucore::error::UError;\n")],
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("forbidden by manifest"), "got: {msg}");
    }

    #[test]
    fn expr_rewrites_replace_whole_expressions_only() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.expr_rewrites]]
from = "a > u32::MAX.into()"
to = "a > i64::from(u32::MAX)"
"#,
            &[(
                "lib/demo.rs",
                "fn x(a: i64, b: i64) -> bool { a > u32::MAX.into() || b > u32::MAX.into() }\n",
            )],
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(
            body.contains("a > i64::from(u32::MAX) || b > u32::MAX.into()"),
            "got: {body}"
        );
    }

    #[test]
    fn replace_with_action_rewrites_use_path() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "uucore::error::UError"
action = "replace_with"
target = "crate::error::Error"
"#,
            &[("lib/demo.rs", "use uucore::error::UError;\n")],
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        assert_eq!(written.len(), 1);
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(
            body.contains("use crate::error::Error as UError;"),
            "got: {body}"
        );
        assert!(!body.contains("uucore::error::UError"), "got: {body}");
    }

    #[test]
    fn replace_with_preserves_matching_leaf_without_alias() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "uucore::extendedbigdecimal"
action = "replace_with"
target = "crate::extendedbigdecimal"
"#,
            &[(
                "lib/demo.rs",
                "use uucore::extendedbigdecimal::ExtendedBigDecimal;\n",
            )],
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(
            body.contains("use crate::extendedbigdecimal::ExtendedBigDecimal;"),
            "got: {body}"
        );
        assert!(!body.contains(" as "), "no alias needed; got: {body}");
    }

    #[test]
    fn replace_with_flattens_use_groups() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "uucore::error::UError"
action = "replace_with"
target = "crate::error::Error"

[[modules.substitutions]]
prefix = "uucore::extendedbigdecimal::ExtendedBigDecimal"
action = "replace_with"
target = "crate::extendedbigdecimal::ExtendedBigDecimal"
"#,
            &[(
                "lib/demo.rs",
                "use uucore::{error::UError, extendedbigdecimal::ExtendedBigDecimal};\n",
            )],
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(
            body.contains("use crate::error::Error as UError;"),
            "got: {body}"
        );
        assert!(
            body.contains("use crate::extendedbigdecimal::ExtendedBigDecimal;"),
            "got: {body}"
        );
    }

    #[test]
    fn replace_with_preserves_existing_alias() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "uucore::error::UError"
action = "replace_with"
target = "crate::error::Error"
"#,
            &[("lib/demo.rs", "use uucore::error::UError as MyErr;\n")],
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(
            body.contains("use crate::error::Error as MyErr;"),
            "got: {body}"
        );
    }

    #[test]
    fn replace_with_missing_target_fails() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "uucore::error::UError"
action = "replace_with"
"#,
            &[("lib/demo.rs", "use uucore::error::UError;\n")],
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("no 'target'"), "got: {msg}");
    }

    #[test]
    fn module_not_in_manifest() {
        let (_tmp, uutils, manifest, out) = fixture("", &[]);
        let err = run(&uutils, "absent", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("not declared"), "got: {msg}");
    }

    /// Manifest + sources for the `fluent` action tests: one opted-in
    /// `translate!` macro backed by two merged message files.
    const FLUENT_MANIFEST: &str = r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "crate::translate"
action = "fluent"
ftl_sources = ["locales/en-US.ftl", "locales/errors/en-US.ftl"]
"#;

    const FLUENT_FILES: &[(&str, &str)] = &[
        ("locales/en-US.ftl", "demo-plain = no more arguments\n"),
        (
            "locales/errors/en-US.ftl",
            "demo-args = format '{ $format }' has no % directive\n\
             demo-escape = invalid universal character name \\{ $escape }{ $digits }\n\
             demo-brace = unmatched } brace\n\
             demo-brace-arg = unmatched } brace for { $who }\n\
             demo-select = { $n ->\n    [one] a\n   *[other] b\n  }\n",
        ),
    ];

    fn fluent_fixture(body: &str) -> (TempDir, PathBuf, PathBuf, PathBuf) {
        let mut files: Vec<(&str, &str)> = FLUENT_FILES.to_vec();
        files.push(("lib/demo.rs", body));
        fixture(FLUENT_MANIFEST, &files)
    }

    #[test]
    fn fluent_folds_keyed_message_to_literal() {
        let (_tmp, uutils, manifest, out) = fluent_fixture(
            "use crate::translate;\npub fn m() -> String { translate!(\"demo-plain\") }\n",
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(
            body.contains("String::from(\"no more arguments\")"),
            "got: {body}"
        );
        // The macro no longer exists at runtime, so its import must go.
        assert!(!body.contains("use crate::translate"), "got: {body}");
        assert!(!body.contains("translate!"), "got: {body}");
    }

    #[test]
    fn fluent_folds_placeables_into_format_call() {
        let (_tmp, uutils, manifest, out) = fluent_fixture(
            "use crate::translate;\n\
             pub fn m(f: &str) -> String { translate!(\"demo-args\", \"format\" => f) }\n",
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(
            body.contains("format!(\"format '{}' has no % directive\", f)"),
            "got: {body}"
        );
    }

    /// Arguments bind by name, not by position — a message may interpolate
    /// its slots in a different order than the call lists them.
    #[test]
    fn fluent_binds_arguments_by_name_not_position() {
        let (_tmp, uutils, manifest, out) = fluent_fixture(
            "use crate::translate;\n\
             pub fn m(a: char, b: &str) -> String {\n\
             translate!(\"demo-escape\", \"digits\" => b, \"escape\" => a) }\n",
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(
            body.contains("format!(\"invalid universal character name \\\\{}{}\", a, b)"),
            "got: {body}"
        );
    }

    /// A slot-free message renders as literal text, so a brace in it must
    /// NOT pick up `format!`'s `{{` escaping.
    #[test]
    fn fluent_literal_message_keeps_braces_unescaped() {
        let (_tmp, uutils, manifest, out) = fluent_fixture(
            "use crate::translate;\npub fn m() -> String { translate!(\"demo-brace\") }\n",
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(
            body.contains(r#"String::from("unmatched } brace")"#),
            "got: {body}"
        );
    }

    /// ...whereas the same brace inside a `format!` string must be escaped.
    #[test]
    fn fluent_format_message_escapes_braces() {
        let (_tmp, uutils, manifest, out) = fluent_fixture(
            "use crate::translate;\n\
             pub fn m(w: &str) -> String { translate!(\"demo-brace-arg\", \"who\" => w) }\n",
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(
            body.contains(r#"format!("unmatched }} brace for {}", w)"#),
            "got: {body}"
        );
    }

    #[test]
    fn fluent_missing_key_aborts_port() {
        let (_tmp, uutils, manifest, out) = fluent_fixture(
            "use crate::translate;\npub fn m() -> String { translate!(\"demo-absent\") }\n",
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("no message for"), "got: {msg}");
    }

    #[test]
    fn fluent_missing_argument_aborts_port() {
        let (_tmp, uutils, manifest, out) = fluent_fixture(
            "use crate::translate;\npub fn m() -> String { translate!(\"demo-args\") }\n",
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("passes no 'format' argument"), "got: {msg}");
    }

    #[test]
    fn fluent_extra_argument_aborts_port() {
        let (_tmp, uutils, manifest, out) = fluent_fixture(
            "use crate::translate;\n\
             pub fn m() -> String { translate!(\"demo-plain\", \"x\" => 1) }\n",
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("does not interpolate"), "got: {msg}");
    }

    /// Selectors render differently per locale, so folding one at port
    /// time would bake in text that is simply wrong for other inputs.
    #[test]
    fn fluent_selector_message_aborts_port() {
        let (_tmp, uutils, manifest, out) = fluent_fixture(
            "use crate::translate;\n\
             pub fn m(n: usize) -> String { translate!(\"demo-select\", \"n\" => n) }\n",
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("unsupported Fluent placeable"), "got: {msg}");
    }

    /// The import-level gate can be bypassed by a fully-qualified call, so
    /// the rewriter enforces opt-in too.
    #[test]
    fn fluent_macro_without_opt_in_aborts_port() {
        let (_tmp, uutils, manifest, out) = fluent_fixture(
            "use crate::translate;\n\
             pub fn m() -> String { translate_text!(\"demo-plain\") }\n",
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("no [[modules.substitutions]]"), "got: {msg}");
    }

    #[test]
    fn fluent_action_without_ftl_sources_fails() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "crate::translate"
action = "fluent"
"#,
            &[("lib/demo.rs", "use crate::translate;\n")],
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("ftl_sources"), "got: {msg}");
    }

    /// Opting one macro in must not open the door to linking Fluent.
    #[test]
    fn fluent_action_does_not_permit_fluent_crate_import() {
        let (_tmp, uutils, manifest, out) =
            fluent_fixture("use crate::translate;\nuse fluent::FluentBundle;\n");
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("not safely vendorable"), "got: {msg}");
    }

    #[test]
    fn directory_source_walks_recursively() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo"
out = "demo"
"#,
            &[
                ("lib/demo/mod.rs", "pub mod inner;\npub fn a() {}\n"),
                ("lib/demo/inner.rs", "use std::io;\npub fn b() {}\n"),
            ],
        );
        let written = run(&uutils, "demo", "v1", &manifest, &out).unwrap();
        assert_eq!(written.len(), 2, "got: {written:?}");
        for p in &written {
            let body = fs::read_to_string(p).unwrap();
            assert!(body.starts_with("// GENERATED by bashkit-coreutils-port"));
        }
    }

    #[test]
    fn nested_use_groups_are_flattened() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"
"#,
            &[("lib/demo.rs", "use uucore::{error::UError, format::sci};\n")],
        );
        // The first internal path in the group should surface as
        // unresolved — verifies group flattening.
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("unresolved import"), "got: {msg}");
    }

    #[test]
    fn inline_action_vendors_source_file_alongside() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo"

[[modules.substitutions]]
prefix = "uucore::extendedbigdecimal"
action = "inline"
inline_source = "lib/extendedbigdecimal.rs"
"#,
            &[
                (
                    "lib/demo.rs",
                    "use uucore::extendedbigdecimal::ExtendedBigDecimal;\n",
                ),
                (
                    "lib/extendedbigdecimal.rs",
                    "use std::fmt::Display;\npub struct ExtendedBigDecimal;\n",
                ),
            ],
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        assert_eq!(written.len(), 2, "got: {written:?}");

        // Module body uses an absolute generated-module path so the
        // sibling-vendored file is reachable from nested module depths.
        let module_body = fs::read_to_string(&written[0]).unwrap();
        assert!(
            module_body.contains(
                "use crate::builtins::generated::extendedbigdecimal::ExtendedBigDecimal;"
            ),
            "got: {module_body}"
        );

        // Inlined file is vendored next to the module with its own banner.
        let inlined_body = fs::read_to_string(&written[1]).unwrap();
        assert!(
            inlined_body.starts_with("// GENERATED by bashkit-coreutils-port"),
            "got: {inlined_body}"
        );
        assert!(
            inlined_body.contains("pub struct ExtendedBigDecimal;"),
            "got: {inlined_body}"
        );
    }

    #[test]
    fn strips_upstream_cfg_test_modules() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"
"#,
            &[(
                "lib/demo.rs",
                "#[cfg(test)]\nmod tests { use crate::original_topology::Thing; }\npub fn live() {}\n",
            )],
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(body.contains("pub fn live() {}"), "got: {body}");
        assert!(!body.contains("original_topology"), "got: {body}");
    }

    #[test]
    fn strips_upstream_rustdoc_attrs() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"
"#,
            &[(
                "lib/demo.rs",
                "/// Example assumes `use uucore::format::printf;`.\npub fn live() {}\n",
            )],
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(body.contains("pub fn live() {}"), "got: {body}");
        assert!(!body.contains("uucore::format"), "got: {body}");
    }

    #[test]
    fn relative_self_use_group_rewrites_to_module_import() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo.rs"

[[modules.substitutions]]
prefix = "crate::support"
action = "replace_with"
target = "crate::builtins::generated::support"
"#,
            &[(
                "lib/demo.rs",
                "use super::num_format::{self, Formatter};\nuse crate::support::Thing;\n",
            )],
        );
        let written = run(&uutils, "demo", "x", &manifest, &out).unwrap();
        let body = fs::read_to_string(&written[0]).unwrap();
        assert!(body.contains("use super::num_format;"), "got: {body}");
        assert!(
            body.contains("use super::num_format::Formatter;"),
            "got: {body}"
        );
        assert!(!body.contains("::self;"), "got: {body}");
    }

    #[test]
    fn inline_missing_inline_source_field_fails() {
        let (_tmp, uutils, manifest, out) = fixture(
            r#"
[[modules]]
name = "demo"
source = "lib/demo.rs"
out = "demo"

[[modules.substitutions]]
prefix = "uucore::extendedbigdecimal"
action = "inline"
"#,
            &[(
                "lib/demo.rs",
                "use uucore::extendedbigdecimal::ExtendedBigDecimal;\n",
            )],
        );
        let err = run(&uutils, "demo", "x", &manifest, &out).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("inline_source"), "got: {msg}");
    }
}
