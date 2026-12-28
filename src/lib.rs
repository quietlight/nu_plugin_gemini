//! `nu_plugin_gemini`: Google's Gemini Decisions API as nu commands, for
//! images.
//!
//! Pipe in an image, ask a typed question, get a typed answer back:
//!
//! ```nu
//! 'IMG_0042.JPG' | gemini noul 'Is there an animal in this photo?'
//! ```
//!
//! `api` and `picture` know nothing about nu, so the `gemini-decide`
//! executable uses them too.

use nu_plugin::{EngineInterface, EvaluatedCall, Plugin, SimplePluginCommand};
use nu_protocol::{
    Category, Example, LabeledError, Record, Signature, Span, SyntaxShape, Type, Value,
};
use serde_json::{Map, Number, Value as Json, json};
use std::path::PathBuf;

pub mod api;
pub mod picture;

use picture::Picture;

pub struct GeminiPlugin;

impl Plugin for GeminiPlugin {
    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").into()
    }

    fn commands(&self) -> Vec<Box<dyn nu_plugin::PluginCommand<Plugin = Self>>> {
        vec![
            Box::new(Gemini),
            Box::new(Noul),
            Box::new(Choice),
            Box::new(Score),
            Box::new(Ask),
            Box::new(Render),
        ]
    }
}

fn err(msg: impl Into<String>, span: Span) -> LabeledError {
    let msg = msg.into();
    LabeledError::new(msg.clone()).with_label(msg, span)
}

fn category() -> Category {
    Category::Custom("gemini".into())
}

fn any_record() -> SyntaxShape {
    SyntaxShape::Record(std::iter::empty().collect())
}

/// Every question command: images piped in, and the flags that go with them.
fn base_signature(name: &str, output: Type) -> Signature {
    Signature::build(name)
        .input_output_type(Type::Any, output)
        .named(
            "context",
            SyntaxShape::String,
            "Rules or background the model should read first.",
            Some('c'),
        )
        .named(
            "examples",
            any_record(),
            "Example images: a record of label -> image or list of images.",
            Some('e'),
        )
        .named(
            "resolution",
            SyntaxShape::String,
            "low, medium, high or ultra_high: detail against token cost.",
            Some('r'),
        )
        .named(
            "model",
            SyntaxShape::String,
            "Model name (default: gemini-decision-2).",
            Some('m'),
        )
        .switch("raw", "Send bat bmps as they are, not rendered.", None)
        .category(category())
}

/// A path (relative to nu's directory, `~` allowed) or image bytes.
fn picture(engine: &EngineInterface, value: &Value, raw: bool) -> Result<Picture, LabeledError> {
    let span = value.span();
    match value {
        Value::Binary { val, .. } => Picture::from_bytes(val.to_vec(), raw),
        Value::String { val, .. } | Value::Glob { val, .. } => {
            let path = match (val.strip_prefix("~/"), std::env::var_os("HOME")) {
                (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
                _ => PathBuf::from(engine.get_current_dir()?).join(val),
            };
            Picture::open(&path, raw)
        }
        other => Err(format!(
            "expected an image path or bytes, got {}",
            other.get_type()
        )),
    }
    .map_err(|e| err(e, span))
}

/// One image or a list of them.
fn pictures(
    engine: &EngineInterface,
    value: &Value,
    raw: bool,
) -> Result<Vec<Picture>, LabeledError> {
    match value {
        Value::List { vals, .. } => vals.iter().map(|v| picture(engine, v, raw)).collect(),
        one => Ok(vec![picture(engine, one, raw)?]),
    }
}

/// Send `questions` about the piped-in images; returns the whole reply.
fn ask(
    engine: &EngineInterface,
    call: &EvaluatedCall,
    input: &Value,
    questions: Json,
) -> Result<Json, LabeledError> {
    let span = call.head;
    if matches!(input, Value::Nothing { .. }) {
        return Err(LabeledError::new("no image to ask about")
            .with_label("pipe an image path or bytes into this command", span)
            .with_help("e.g. 'IMG_0042.JPG' | gemini noul \"...\""));
    }
    let raw = call.has_flag("raw")?;
    let mut examples = Vec::new();
    if let Some(value) = call.get_flag::<Value>("examples")? {
        for (label, images) in value.as_record()?.iter() {
            for p in pictures(engine, images, raw)? {
                examples.push((label.clone(), p));
            }
        }
    }
    let input = api::Input {
        context: call.get_flag("context")?,
        examples,
        images: pictures(engine, input, raw)?,
        resolution: call.get_flag("resolution")?,
    };
    let model: Option<String> = call.get_flag("model")?;
    let env_key = engine
        .get_env_var(api::KEY_ENV)?
        .and_then(|v| v.into_string().ok());
    let key = api::api_key(env_key).map_err(|e| err(e, span))?;
    api::decide(
        &key,
        model.as_deref().unwrap_or(api::DEFAULT_MODEL),
        &input,
        &questions,
    )
    .map_err(|e| err(e, span))
}

/// Ask one question; returns its answer.
fn ask_one(
    engine: &EngineInterface,
    call: &EvaluatedCall,
    input: &Value,
    question: Json,
) -> Result<Map<String, Json>, LabeledError> {
    let reply = ask(engine, call, input, json!({ "q": question }))?;
    api::answer(&reply, "q").map_err(|e| err(e, call.head))
}

// ── gemini ──────────────────────────────────────────────────────────────────

pub struct Gemini;

impl SimplePluginCommand for Gemini {
    type Plugin = GeminiPlugin;

    fn name(&self) -> &str {
        "gemini"
    }

    fn description(&self) -> &str {
        "Ask Google's Gemini Decisions API typed questions about images."
    }

    fn extra_description(&self) -> &str {
        "Pipe the image in and give the question as the argument:

  <image> | gemini noul   '<yes/no question>'
  <image> | gemini choice '<question>' [<option> <option> ...]
  <image> | gemini score  '<question>' ['<lowest level>' ... '<highest level>']

<image> is a file path, image bytes, or a list of them. A list is judged together, \
in one request; to judge images one by one, use each or par-each.

The answer is a probability or a pick, never text. Bat recorder bmps are rendered \
to a readable png first (see gemini render).

The key is read from ~/.config/gemini/api_key, else $env.GEMINI_API_KEY."
    }

    fn signature(&self) -> Signature {
        Signature::build(self.name()).category(category())
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![
            Example {
                example: "'IMG_0042.JPG' | gemini noul 'Is there an animal in this photo?'",
                description: "Yes/no question about one photo; returns the probability of yes, e.g. 0.93",
                result: None,
            },
            Example {
                example: "'IMG_0042.JPG' | gemini choice 'Which animal is this?' [rat possum stoat other empty]",
                description: "Pick from a list; returns {choice, confidence, probabilities}",
                result: None,
            },
            Example {
                example: "'clip.png' | gemini choice 'Which kiwi is calling?' [male female] --examples {male: [m1.png m2.png], female: [f1.png f2.png]}",
                description: "The same, with labelled example images to compare against",
                result: None,
            },
            Example {
                example: "ls *.JPG | par-each {|f| {name: $f.name, animal: ($f.name | gemini noul 'Is there an animal in this photo?')} }",
                description: "Ask about every photo in a folder, one request each",
                result: None,
            },
        ]
    }

    fn run(
        &self,
        _plugin: &GeminiPlugin,
        engine: &EngineInterface,
        call: &EvaluatedCall,
        _input: &Value,
    ) -> Result<Value, LabeledError> {
        Ok(Value::string(engine.get_help()?, call.head))
    }
}

// ── gemini noul ─────────────────────────────────────────────────────────────

pub struct Noul;

impl SimplePluginCommand for Noul {
    type Plugin = GeminiPlugin;

    fn name(&self) -> &str {
        "gemini noul"
    }

    fn description(&self) -> &str {
        "Probability (0-1) that a yes/no question about the image is yes."
    }

    fn extra_description(&self) -> &str {
        "Near 0.5 means yes and no are about equally likely, not 'medium'. \
         Use one noul per label when several may apply."
    }

    fn signature(&self) -> Signature {
        base_signature(self.name(), Type::Float)
            .required(
                "question",
                SyntaxShape::String,
                "A yes/no question about the image.",
            )
            .named("yes", SyntaxShape::String, "What counts as yes.", None)
            .named("no", SyntaxShape::String, "What counts as no.", None)
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![
            Example {
                example: "'IMG_0042.JPG' | gemini noul 'Is there an animal in this photo?'",
                description: "Ask about one photo; returns e.g. 0.93",
                result: None,
            },
            Example {
                example: "ls *.JPG | par-each {|f| {name: $f.name, animal: ($f.name | gemini noul 'Is there an animal in this photo?')} }",
                description: "Ask about every photo in a folder",
                result: None,
            },
        ]
    }

    fn run(
        &self,
        _plugin: &GeminiPlugin,
        engine: &EngineInterface,
        call: &EvaluatedCall,
        input: &Value,
    ) -> Result<Value, LabeledError> {
        let question: String = call.req(0)?;
        let yes: Option<String> = call.get_flag("yes")?;
        let no: Option<String> = call.get_flag("no")?;
        let question = api::noul(&question, yes.as_deref(), no.as_deref());
        ask_one(engine, call, input, question)?
            .get("noul")
            .and_then(Json::as_f64)
            .map(|p| Value::float(p, call.head))
            .ok_or_else(|| err("Gemini's noul answer has no probability", call.head))
    }
}

// ── gemini choice ───────────────────────────────────────────────────────────

pub struct Choice;

impl SimplePluginCommand for Choice {
    type Plugin = GeminiPlugin;

    fn name(&self) -> &str {
        "gemini choice"
    }

    fn description(&self) -> &str {
        "Pick one of the options you define: {choice, confidence, probabilities}."
    }

    fn extra_description(&self) -> &str {
        "Options are a record of name -> description, or a list of names that \
         explain themselves (2 to 255). Include an 'other' option when nothing \
         may fit; the model cannot pick an option you left out."
    }

    fn signature(&self) -> Signature {
        base_signature(self.name(), Type::record())
            .required("question", SyntaxShape::String, "What to choose.")
            .required(
                "options",
                SyntaxShape::OneOf(vec![
                    any_record(),
                    SyntaxShape::List(Box::new(SyntaxShape::String)),
                ]),
                "Option name -> description, or a list of names.",
            )
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![
            Example {
                example: "'IMG_0042.JPG' | gemini choice 'Which animal is this?' [rat mouse possum stoat other empty]",
                description: "Name the animal in a photo",
                result: None,
            },
            Example {
                example: "'clip.png' | gemini choice 'Which kiwi is calling?' {male: 'high, slow, evenly spaced notes', female: 'lower, faster, fuzzier notes'} --examples {male: [m1.png m2.png], female: [f1.png f2.png]}",
                description: "Classify a spectrogram against example images",
                result: None,
            },
        ]
    }

    fn run(
        &self,
        _plugin: &GeminiPlugin,
        engine: &EngineInterface,
        call: &EvaluatedCall,
        input: &Value,
    ) -> Result<Value, LabeledError> {
        let question: String = call.req(0)?;
        let options: Value = call.req(1)?;
        let question =
            api::choice(&question, to_json(&options)?).map_err(|e| err(e, options.span()))?;
        let answer = ask_one(engine, call, input, question)?;
        Ok(from_json(&Json::Object(answer), call.head))
    }
}

// ── gemini score ────────────────────────────────────────────────────────────

pub struct Score;

impl SimplePluginCommand for Score {
    type Plugin = GeminiPlugin;

    fn name(&self) -> &str {
        "gemini score"
    }

    fn description(&self) -> &str {
        "Place the image on ordered levels you define: {score, confidence, legend, probabilities}."
    }

    fn extra_description(&self) -> &str {
        "Levels are a list, lowest first (2 to 255, best under 10); score is the \
         probability-weighted position starting at 0, so it can fall between \
         levels. Describe each level as a concrete situation."
    }

    fn signature(&self) -> Signature {
        base_signature(self.name(), Type::record())
            .required("question", SyntaxShape::String, "The dimension to rate.")
            .required(
                "levels",
                SyntaxShape::List(Box::new(SyntaxShape::String)),
                "Level descriptions, lowest first.",
            )
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![Example {
            example: "'clip.png' | gemini score 'How clear is the call?' ['no call' 'faint, partly masked' 'clear' 'loud and clean']",
            description: "Rate the quality of a recording",
            result: None,
        }]
    }

    fn run(
        &self,
        _plugin: &GeminiPlugin,
        engine: &EngineInterface,
        call: &EvaluatedCall,
        input: &Value,
    ) -> Result<Value, LabeledError> {
        let question: String = call.req(0)?;
        let levels: Value = call.req(1)?;
        let answer = ask_one(
            engine,
            call,
            input,
            api::score(&question, to_json(&levels)?),
        )?;
        Ok(from_json(&Json::Object(answer), call.head))
    }
}

// ── gemini ask ──────────────────────────────────────────────────────────────

pub struct Ask;

impl SimplePluginCommand for Ask {
    type Plugin = GeminiPlugin;

    fn name(&self) -> &str {
        "gemini ask"
    }

    fn description(&self) -> &str {
        "Several questions about the same image in one request: {answers, usage}."
    }

    fn extra_description(&self) -> &str {
        "The image is billed once however many questions there are. Each value is a \
         Decisions API question: {type: noul|choice|score, instructions, criteria?}. \
         Question names are not sent to the model, so put the whole meaning in \
         instructions. usage has the token counts."
    }

    fn signature(&self) -> Signature {
        base_signature(self.name(), Type::record()).required(
            "questions",
            any_record(),
            "Question name -> {type, instructions, criteria?}.",
        )
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![Example {
            example: "'20250117_223854.bmp' | gemini ask {lt: {type: noul, instructions: 'Is there a long-tailed bat?'}, st: {type: noul, instructions: 'Is there a short-tailed bat?'}} --context (open rules.txt)",
            description: "Two bat species, one request",
            result: None,
        }]
    }

    fn run(
        &self,
        _plugin: &GeminiPlugin,
        engine: &EngineInterface,
        call: &EvaluatedCall,
        input: &Value,
    ) -> Result<Value, LabeledError> {
        let questions: Value = call.req(0)?;
        let reply = ask(engine, call, input, to_json(&questions)?)?;
        Ok(from_json(&reply, call.head))
    }
}

// ── gemini render ───────────────────────────────────────────────────────────

pub struct Render;

impl SimplePluginCommand for Render {
    type Plugin = GeminiPlugin;

    fn name(&self) -> &str {
        "gemini render"
    }

    fn description(&self) -> &str {
        "The image bytes the model would be sent, without sending them."
    }

    fn extra_description(&self) -> &str {
        "A bat recorder bmp comes back as the rendered png: time left to right, \
         0-88 kHz upwards, dark = loud, folded into stacked strips. Any other \
         image comes back unchanged."
    }

    fn signature(&self) -> Signature {
        Signature::build(self.name())
            .input_output_type(Type::Any, Type::Binary)
            .category(category())
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![Example {
            example: "'20250117_223854.bmp' | gemini render | save bat.png",
            description: "See a bat file as the model does",
            result: None,
        }]
    }

    fn run(
        &self,
        _plugin: &GeminiPlugin,
        engine: &EngineInterface,
        call: &EvaluatedCall,
        input: &Value,
    ) -> Result<Value, LabeledError> {
        Ok(Value::binary(
            picture(engine, input, false)?.bytes,
            call.head,
        ))
    }
}

// ── nu <-> JSON ─────────────────────────────────────────────────────────────

/// nu value -> JSON, for question definitions.
fn to_json(value: &Value) -> Result<Json, LabeledError> {
    let span = value.span();
    Ok(match value {
        Value::Nothing { .. } => Json::Null,
        Value::Bool { val, .. } => Json::Bool(*val),
        Value::Int { val, .. } => Json::from(*val),
        Value::Float { val, .. } => Number::from_f64(*val)
            .map(Json::Number)
            .ok_or_else(|| err("NaN and infinity have no JSON form", span))?,
        Value::String { val, .. } | Value::Glob { val, .. } => Json::String(val.clone()),
        Value::List { vals, .. } => {
            Json::Array(vals.iter().map(to_json).collect::<Result<_, _>>()?)
        }
        Value::Record { val, .. } => Json::Object(
            val.iter()
                .map(|(k, v)| Ok((k.clone(), to_json(v)?)))
                .collect::<Result<_, LabeledError>>()?,
        ),
        other => {
            return Err(err(
                format!("cannot use a {} in a question", other.get_type()),
                span,
            ));
        }
    })
}

/// JSON -> nu value, for the reply.
fn from_json(json: &Json, span: Span) -> Value {
    match json {
        Json::Null => Value::nothing(span),
        Json::Bool(b) => Value::bool(*b, span),
        Json::Number(n) => match n.as_i64() {
            Some(i) => Value::int(i, span),
            None => Value::float(n.as_f64().unwrap_or(f64::NAN), span),
        },
        Json::String(s) => Value::string(s.clone(), span),
        Json::Array(items) => Value::list(items.iter().map(|j| from_json(j, span)).collect(), span),
        Json::Object(map) => Value::record(
            map.iter()
                .map(|(k, v)| (k.clone(), from_json(v, span)))
                .collect::<Record>(),
            span,
        ),
    }
}
