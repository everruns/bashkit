//! Python Skill Imports Example
//!
//! An agent skill whose scripts share code through a `lib/` package. Local
//! `.py` imports are off by default; `PythonLimits::vfs_imports(true)` lets
//! `import` load modules from the virtual filesystem, using CPython's search
//! order (script directory, then exported `PYTHONPATH`).
//!
//! Run with: cargo run --features python --example python_skill_imports

use bashkit::{Bash, PythonLimits};

#[global_allocator]
static ALLOC: bashkit::MeteredAllocator = bashkit::MeteredAllocator;

const SKILL: &[(&str, &str)] = &[
    ("/skill/lib/__init__.py", ""),
    ("/skill/lib/schema.py", "FIELDS = ['id', 'name', 'total']\n"),
    (
        "/skill/lib/client.py",
        "from lib.schema import FIELDS\n\n\
         def rows():\n    \
             return [dict(zip(FIELDS, (1, 'ada', 30))), dict(zip(FIELDS, (2, 'bob', 12)))]\n",
    ),
    (
        "/skill/scripts/fmt.py",
        "def money(n):\n    return f'${n:.2f}'\n",
    ),
    (
        "/skill/scripts/report.py",
        "import fmt                      # sibling of this script\n\
         from lib.client import rows     # shared package via PYTHONPATH\n\
         for row in rows():\n    \
             print(row['name'], fmt.money(row['total']))\n",
    ),
];

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut bash = Bash::builder()
        .python_with_limits(
            PythonLimits::default()
                .vfs_imports(true)
                // Per-run caps; these are the defaults, shown for reference.
                .max_import_modules(256)
                .max_import_module_bytes(1024 * 1024)
                .max_import_lookups(1024),
        )
        .env("BASHKIT_ALLOW_INPROCESS_PYTHON", "1")
        .build();

    let fs = bash.fs();
    for (path, source) in SKILL {
        let path = std::path::Path::new(path);
        fs.mkdir(path.parent().unwrap(), true).await?;
        fs.write_file(path, source.as_bytes()).await?;
    }

    println!("--- Run the skill script ---");
    let r = bash
        .exec("export PYTHONPATH=/skill\ncd / && python3 /skill/scripts/report.py")
        .await?;
    print!("{}{}", r.stdout, r.stderr);
    assert_eq!(r.stdout, "ada $30.00\nbob $12.00\n");

    println!("\n--- Without PYTHONPATH the shared package is not found ---");
    let r = bash
        .exec("unset PYTHONPATH; cd /skill && python3 scripts/report.py")
        .await?;
    print!("{}", r.stderr.lines().last().unwrap_or_default());
    println!();
    assert!(r.stderr.contains("No module named 'lib'"));

    println!("\n--- A VFS json.py never shadows the bundled module ---");
    fs.write_file(
        std::path::Path::new("/skill/scripts/json.py"),
        b"raise SystemExit('shadowed')\n",
    )
    .await?;
    let r = bash
        .exec("cd /skill/scripts && python3 -c 'import json; print(json.dumps({\"ok\": True}))'")
        .await?;
    print!("{}", r.stdout);
    assert_eq!(r.stdout, "{\"ok\": true}\n");

    Ok(())
}
