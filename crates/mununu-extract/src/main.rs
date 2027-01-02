//! Mununu extraction frontend — `ast` builds a model from TypeScript/Python/Rust source code.
//!
//! RTL and C firmware are read by the `mununu` binary (`sv verify-auto`, `codesign extract-c`).

use clap::{Parser, Subcommand};
use mununu_core::adapter::extraction::ast_extract;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "mununu-extract",
    about = "Model extraction from source code",
    after_help = "SystemVerilog is read by `mununu sv verify-auto`, C firmware by `mununu codesign extract-c`."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// AST-based extraction from TypeScript/Python/Rust source code.
    Ast {
        /// Path to the extraction config (.extract.json).
        config: PathBuf,

        /// Path to the source file to extract from.
        #[arg(long)]
        source: PathBuf,

        /// Output path for the generated .espec.json. Defaults to stdout.
        #[arg(long, short)]
        output: Option<PathBuf>,

        /// Override the source language (typescript, python, rust).
        #[arg(long)]
        language: Option<String>,

        /// List available domain profiles and exit.
        #[arg(long)]
        list_domains: bool,

        /// List supported composition modes (synchronous / asynchronous)
        /// with one-line semantics, then exit. Mirrors `--list-domains`.
        /// Useful when authoring a `composition.type` field in an
        /// extract config and wanting to know the trade-offs.
        #[arg(long)]
        list_composition_modes: bool,

        /// Phase B: scan source for concurrency idioms (asyncio.gather,
        /// Promise.all, etc.) and print findings as JSON to stdout
        /// (or `--output`). Skips full extraction. Useful as a pre-pass
        /// when authoring a `composition.instances[]` block — the
        /// findings list call sites and suggested instance counts.
        ///
        /// The config argument is still required (used to resolve the
        /// source language when not explicitly set via `--language`).
        #[arg(long)]
        propose_composition: bool,
    },
}

fn main() {
    mununu_core::closed_output::run(run_command);
}

/// Parses the command line and runs it; [`main`] handles an output that cannot be written.
fn run_command() {
    let cli = Cli::parse();

    let result = match cli.command {
        Command::Ast {
            config,
            source,
            output,
            language,
            list_domains,
            list_composition_modes,
            propose_composition,
        } => run_ast(
            &config,
            &source,
            output.as_deref(),
            language.as_deref(),
            list_domains,
            list_composition_modes,
            propose_composition,
        ),
    };

    if let Err(e) = result {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}

fn run_ast(
    config_path: &std::path::Path,
    source_path: &std::path::Path,
    output: Option<&std::path::Path>,
    language: Option<&str>,
    list_domains: bool,
    list_composition_modes: bool,
    propose_composition: bool,
) -> Result<(), String> {
    if list_domains {
        println!("Available domain profiles:");
        for name in ast_extract::domain::available_profiles() {
            let profile = ast_extract::domain::get_profile(name).unwrap();
            println!("  {name:30} — {}", profile.description);
        }
        return Ok(());
    }

    if list_composition_modes {
        println!("Available composition modes:");
        println!(
            "  synchronous   — Shared-alphabet labels fire jointly across instances; \n\
             \x20                independent labels collapse into a single joint step."
        );
        println!(
            "  asynchronous  — Shared-alphabet labels fire jointly; independent labels \n\
             \x20                interleave in either order without fairness constraints. \n\
             \x20                Sound for safety; unsound for liveness without explicit \n\
             \x20                fairness assumptions."
        );
        return Ok(());
    }

    let config_content = std::fs::read_to_string(config_path)
        .map_err(|e| format!("Failed to read config '{}': {e}", config_path.display()))?;

    let source_content = std::fs::read_to_string(source_path)
        .map_err(|e| format!("Failed to read source '{}': {e}", source_path.display()))?;

    if propose_composition {
        return run_propose_composition(&source_content, source_path, language, output);
    }

    let language = language
        .or_else(|| {
            source_path.to_str().and_then(|p| {
                let ext = p.rsplit('.').next()?;
                match ext {
                    "ts" | "tsx" | "js" => Some("typescript"),
                    "py" => Some("python"),
                    "rs" => Some("rust"),
                    _ => None,
                }
            })
        })
        .unwrap_or("typescript");

    eprintln!(
        "Extracting from {} ({}) ...",
        source_path.display(),
        language
    );

    let spec = ast_extract::extract_from_source(&config_content, &source_content, language)?;

    eprintln!(
        "Extracted: {} automata, {} properties",
        spec.model_config.automata.len(),
        spec.model_config.properties.len(),
    );
    for aut in &spec.model_config.automata {
        eprintln!(
            "  {} — {} states, {} transitions",
            aut.id,
            aut.states.len(),
            aut.transitions.len(),
        );
    }

    write_json(&spec, output)
}

/// Phase B — scan a source file for concurrency idioms (asyncio.gather,
/// Promise.all, etc.) and emit findings as JSON. Pre-pass for authoring
/// a `composition.instances[]` block: each finding is suggestion-grade
/// and the user reviews before promoting it into the extract config.
fn run_propose_composition(
    source_content: &str,
    source_path: &std::path::Path,
    language: Option<&str>,
    output: Option<&std::path::Path>,
) -> Result<(), String> {
    use ast_extract::concurrency_detect;
    use ast_extract::parser;

    let lang = language
        .and_then(parser::SourceLanguage::from_name)
        .or_else(|| {
            source_path
                .to_str()
                .and_then(parser::SourceLanguage::from_extension)
        })
        .ok_or_else(|| {
            format!(
                "Could not infer source language from '{}' — pass --language",
                source_path.display()
            )
        })?;

    let parsed = parser::parse_source(source_content, lang)?;
    let findings = concurrency_detect::detect_concurrency(&parsed);

    eprintln!("Detected {} concurrency idiom(s)", findings.len());
    for f in &findings {
        eprintln!("  line {}: {} — {}", f.line, f.detector_id, f.description);
    }

    write_json(&findings, output)
}

fn write_json<T: serde::Serialize>(
    value: &T,
    output: Option<&std::path::Path>,
) -> Result<(), String> {
    let json = serde_json::to_string_pretty(value)
        .map_err(|e| format!("Failed to serialize output: {e}"))?;

    if let Some(path) = output {
        std::fs::write(path, &json)
            .map_err(|e| format!("Failed to write '{}': {e}", path.display()))?;
        eprintln!("Written to {}", path.display());
    } else {
        println!("{json}");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    /// `circt` and `llvm` wrote a model that lacked behaviour of the source, with exit 0 and no
    /// message (#1501). A reader of another input form comes back only with a refusal for what
    /// it does not read.
    #[test]
    fn x1501_the_only_reader_is_the_source_code_one() {
        let names: Vec<String> = Cli::command()
            .get_subcommands()
            .map(|c| c.get_name().to_string())
            .collect();
        assert_eq!(names, ["ast"]);
    }
}
