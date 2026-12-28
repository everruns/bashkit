//! Run a script in a bashkit shell that has the `llm` command.
//!
//! ```text
//! ANTHROPIC_API_KEY=... cargo run --example shell -- 'echo "2+2" | llm -s "Only the number"'
//! ```
//!
//! Uses every provider whose key is in the environment. Without any, a
//! simulated model answers, so the example also runs offline.

use std::time::Duration;

use bashkit::{Bash, ExecutionLimits};
use bashkit_llm::{Llm, LlmLimits, Provider, drivers};
use everruns_llmsim::{LlmSimConfig, LlmSimDriver};

const DEMO: &str = r#"
printf 'def add(a, b):\n    return a - b\n' > add.py
echo '$ cat add.py | llm "What is wrong here? One sentence."'
cat add.py | llm "What is wrong here? One sentence."
echo '$ llm logs -r'
llm logs -r
"#;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut llm = Llm::builder().limits(
        LlmLimits::default()
            .max_calls(Some(20))
            .timeout(Duration::from_secs(120)),
    );
    let from_env = [
        drivers::anthropic::from_env("anthropic"),
        drivers::openai::from_env("openai"),
        drivers::gemini::from_env("gemini"),
        drivers::openrouter::from_env("openrouter"),
    ];
    // An error here means that the provider's key is not set.
    let mut providers: Vec<_> = from_env.into_iter().flatten().collect();
    if providers.is_empty() {
        eprintln!("No API key found, using a simulated model.");
        let driver = LlmSimDriver::new(LlmSimConfig::fixed("It subtracts instead of adding."));
        providers.push(Provider::new("llmsim", driver));
        llm = llm.default_model("llmsim-default");
    }
    for provider in providers {
        llm = llm.provider(provider);
    }
    // The host sees every call, for metering.
    let llm = llm
        .on_call(|call| {
            eprintln!(
                "[{}/{}: {:?} in, {:?} out, ${:.5}]",
                call.provider,
                call.model,
                call.input_tokens,
                call.output_tokens,
                call.cost_usd.unwrap_or_default()
            )
        })
        .build()?;

    let mut bash = Bash::builder()
        .command("llm", llm)
        // Models take longer than the shell's default of 30 seconds.
        .limits(ExecutionLimits::new().timeout(Duration::from_secs(300)))
        .build();
    let script = std::env::args().nth(1).unwrap_or_else(|| DEMO.into());
    // Sinks, so that a reply shows while the model writes it.
    let result = bash
        .execute(&script)
        .stdout(&mut tokio::io::stdout())
        .stderr(&mut tokio::io::stderr())
        .await?;
    std::process::exit(result.exit_code);
}
