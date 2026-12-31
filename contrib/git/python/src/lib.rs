//! `bashkit_git._native`.

use bashkit_add_on::python::AddOnCommand;
use bashkit_git::Git;
use pyo3::prelude::*;

#[pyfunction]
#[pyo3(signature = (*, author=None, max_object_bytes=None, cache_bytes=None))]
fn git(
    author: Option<(String, String)>,
    max_object_bytes: Option<u64>,
    cache_bytes: Option<usize>,
) -> AddOnCommand {
    let mut git = Git::new();
    if let Some((name, email)) = author {
        git = git.author(name, email);
    }
    if let Some(bytes) = max_object_bytes {
        git = git.max_object_bytes(bytes);
    }
    if let Some(bytes) = cache_bytes {
        git = git.cache_bytes(bytes);
    }
    AddOnCommand::new("git", env!("CARGO_PKG_VERSION"), git)
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<AddOnCommand>()?;
    module.add_function(wrap_pyfunction!(git, module)?)?;
    module.add("__version__", env!("CARGO_PKG_VERSION"))
}
