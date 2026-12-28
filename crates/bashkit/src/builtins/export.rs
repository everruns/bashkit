//! export builtin - mark variables for export

use crate::shared_sort::SharedSort as _;
use async_trait::async_trait;

use super::{Builtin, Context};
use crate::error::Result;
use crate::interpreter::{ExecResult, is_internal_variable, is_valid_var_name};

/// export builtin - mark variables for export to child processes
///
/// In Bashkit's virtual environment, this primarily just sets variables.
/// The distinction between exported and non-exported isn't significant
/// since we don't spawn real child processes.
pub struct Export;

#[async_trait]
impl Builtin for Export {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        // Handle `export -p` — print all exported variables
        if ctx.args.first().map(|s| s.as_str()) == Some("-p") {
            let mut output = String::new();
            let mut pairs: Vec<_> = ctx.env.iter().collect();
            pairs.shared_sort_by_key(|(k, _)| (*k).clone());
            for (name, value) in pairs {
                output.push_str(&format!("declare -x {}=\"{}\"\n", name, value));
            }
            return Ok(ExecResult::ok(output));
        }

        let mut stderr = String::new();
        let mut exit_code = 0;

        for arg in ctx.args {
            // Handle NAME=VALUE format
            if let Some(eq_pos) = arg.find('=') {
                let name = &arg[..eq_pos];
                let value = &arg[eq_pos + 1..];
                // Validate variable name
                if !is_valid_var_name(name) {
                    stderr.push_str(&format!("export: `{arg}': not a valid identifier\n"));
                    exit_code = 1;
                    continue;
                }
                // THREAT[TM-INJ-015]: Block internal variable prefix injection via export
                if is_internal_variable(name) {
                    continue;
                }
                // THREAT[TM-INJ-021]: Refuse to overwrite readonly variables and
                // surface the error so callers cannot mistake a silent skip for success.
                if ctx
                    .shell
                    .as_ref()
                    .map(|s| s.is_var_readonly(name))
                    .unwrap_or(false)
                {
                    stderr.push_str(&format!("bash: export: {name}: readonly variable\n"));
                    exit_code = 1;
                    continue;
                }
                ctx.variables.insert(name.to_string(), value.to_string());
            } else {
                // Just marking for export - in our model this is a no-op
                // unless the variable exists, in which case we keep it
            }
        }

        Ok(ExecResult {
            stderr: stderr.into(),
            exit_code,
            ..Default::default()
        })
    }
}
