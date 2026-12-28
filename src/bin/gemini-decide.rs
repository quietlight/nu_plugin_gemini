//! `gemini-decide`: the plugin's questions as a plain executable, JSON on
//! stdout, for Python, Julia or a shell.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use nu_plugin_gemini::api::{self, Input};
use nu_plugin_gemini::picture::Picture;
use serde_json::{Value as Json, json};

/// Ask Google's Gemini Decisions API typed questions about images.
///
/// Prints JSON on stdout; on failure prints the reason on stderr and exits 1.
/// The key is read from ~/.config/gemini/api_key, else $GEMINI_API_KEY.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Yes/no question: {"noul": probability of yes, "confidence"}
    Noul {
        question: String,
        #[command(flatten)]
        about: About,
        /// What counts as yes
        #[arg(long)]
        yes: Option<String>,
        /// What counts as no
        #[arg(long)]
        no: Option<String>,
    },
    /// Pick one option: {"choice", "confidence", "probabilities"}
    Choice {
        question: String,
        #[command(flatten)]
        about: About,
        /// JSON object of name -> description, JSON list of names, or a,b,c
        #[arg(short, long)]
        options: String,
    },
    /// Place on ordered levels: {"score", "confidence", "legend", "probabilities"}
    Score {
        question: String,
        #[command(flatten)]
        about: About,
        /// JSON list of level descriptions, lowest first
        #[arg(short, long)]
        levels: String,
    },
    /// Several questions in one request: {"answers", "usage"}
    Ask {
        /// JSON object of name -> {"type", "instructions", "criteria"}
        questions: String,
        #[command(flatten)]
        about: About,
    },
    /// Write the image the model would be sent, without sending it
    Render { image: PathBuf, output: PathBuf },
}

#[derive(Args)]
struct About {
    /// Images to judge together in one request; - reads one from stdin
    #[arg(required = true)]
    images: Vec<PathBuf>,
    /// Rules or background the model should read first
    #[arg(short, long)]
    context: Option<String>,
    /// The same, from a file
    #[arg(long, conflicts_with = "context")]
    context_file: Option<PathBuf>,
    /// A labelled example image; repeat for more
    #[arg(short, long = "example", value_name = "LABEL=IMAGE")]
    examples: Vec<String>,
    /// Detail against token cost
    #[arg(short, long, value_parser = api::RESOLUTIONS)]
    resolution: Option<String>,
    #[arg(short, long, default_value = api::DEFAULT_MODEL)]
    model: String,
    /// Send bat bmps as they are, not rendered
    #[arg(long)]
    raw: bool,
}

impl About {
    fn ask(self, questions: Json) -> Result<Json, String> {
        let open = |path: &Path| {
            if path == Path::new("-") {
                let mut bytes = Vec::new();
                std::io::stdin()
                    .read_to_end(&mut bytes)
                    .map_err(|e| format!("stdin: {e}"))?;
                Picture::from_bytes(bytes, self.raw).map_err(|e| format!("stdin: {e}"))
            } else {
                Picture::open(path, self.raw)
            }
        };
        let context = match &self.context_file {
            Some(path) => Some(
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?,
            ),
            None => self.context.clone(),
        };
        let examples = self
            .examples
            .iter()
            .map(|e| {
                let (label, path) = e
                    .split_once('=')
                    .ok_or_else(|| format!("--example {e:?} is not LABEL=IMAGE"))?;
                Ok((label.to_string(), open(Path::new(path))?))
            })
            .collect::<Result<_, String>>()?;
        let images = self
            .images
            .iter()
            .map(|p| open(p))
            .collect::<Result<_, _>>()?;
        let input = Input {
            context,
            examples,
            images,
            resolution: self.resolution,
        };
        let key = api::api_key(std::env::var(api::KEY_ENV).ok())?;
        api::decide(&key, &self.model, &input, &questions)
    }

    fn ask_one(self, question: Json) -> Result<Json, String> {
        let reply = self.ask(json!({ "q": question }))?;
        api::answer(&reply, "q").map(Json::Object)
    }
}

fn parse(what: &str, text: &str) -> Result<Json, String> {
    serde_json::from_str(text).map_err(|e| format!("{what} is not valid JSON: {e}"))
}

fn run(command: Command) -> Result<Option<Json>, String> {
    match command {
        Command::Noul {
            question,
            about,
            yes,
            no,
        } => about.ask_one(api::noul(&question, yes.as_deref(), no.as_deref())),
        Command::Choice {
            question,
            about,
            options,
        } => {
            let options = if options.trim_start().starts_with(['{', '[']) {
                parse("--options", &options)?
            } else {
                options.split(',').map(str::trim).collect()
            };
            about.ask_one(api::choice(&question, options)?)
        }
        Command::Score {
            question,
            about,
            levels,
        } => about.ask_one(api::score(&question, parse("--levels", &levels)?)),
        Command::Ask { questions, about } => {
            about.ask(parse("the questions argument", &questions)?)
        }
        Command::Render { image, output } => {
            let picture = Picture::open(&image, false)?;
            std::fs::write(&output, picture.bytes)
                .map_err(|e| format!("{}: {e}", output.display()))?;
            return Ok(None);
        }
    }
    .map(Some)
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(None) => ExitCode::SUCCESS,
        Ok(Some(json)) => match writeln!(std::io::stdout(), "{json}") {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        },
        Err(e) => {
            eprintln!("gemini-decide: {e}");
            ExitCode::FAILURE
        }
    }
}
