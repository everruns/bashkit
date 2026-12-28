use crate::builtins::jq::jaq_json::{Error, Val, ValR};
use serde_json::{from_value, Value};

/// BASHKIT PATCH: the natives that the jq builtin gets from its host.
fn shell_natives<D: jaq_core::DataT>() -> impl Iterator<Item = jaq_core::native::Fun<D>>
where
    for<'a> D::V<'a>: jaq_std::ValT,
{
    use jaq_core::native::{run, v};
    let silent: [jaq_core::native::Filter<jaq_core::RunPtr<D>>; 2] = [
        ("debug_empty", v(0), |_| Box::new(core::iter::empty())),
        ("stderr_empty", v(0), |_| Box::new(core::iter::empty())),
    ];
    let regex = crate::builtins::jq::regex_compat::funs().into_vec();
    regex.into_iter().chain(silent).map(run)
}

fn yields(x: Val, code: &str, ys: impl Iterator<Item = ValR>) {
    use jaq_core::load::{Arena, File, Loader};
    eprintln!("{}", code.replace('\n', " "));

    let arena = Arena::default();
    let defs = jaq_core::defs()
        .chain(jaq_std::defs())
        .chain(crate::builtins::jq::jaq_json::defs());
    let loader = Loader::new(defs);
    let modules = loader.load(&arena, File { path: (), code }).unwrap();
    let funs = jaq_core::funs()
        // BASHKIT PATCH: jaq-std is built without its optional natives.
        .chain(jaq_std::base_funs())
        .chain(crate::builtins::jq::natives::funs())
        .chain(shell_natives())
        .chain(crate::builtins::jq::jaq_json::funs());
    let filter = jaq_core::Compiler::default()
        .with_funs(funs)
        .compile(modules)
        .unwrap();
    filter.yields(x, ys)
}

pub fn fail(x: Value, f: &str, err: Error) {
    yields(from_value(x).unwrap(), f, core::iter::once(Err(err)))
}

pub fn give(x: Value, f: &str, y: Value) {
    gives(x, f, [y])
}

pub fn gives<const N: usize>(x: Value, f: &str, ys: [Value; N]) {
    let conv = |v| from_value(v).unwrap();
    yields(conv(x), f, ys.into_iter().map(|y| Ok(conv(y))))
}

macro_rules! yields {
    ($func_name:ident, $filter:expr, $output: expr) => {
        #[test]
        fn $func_name() {
            super::common::give(json!(null), $filter, json!($output))
        }
    };
}
