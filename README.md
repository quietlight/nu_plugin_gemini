# nu_plugin_gemini

Google's [Gemini Decisions API](https://aistudio.google.com/docs/decisions-api)
as nushell commands, for images. Pipe in a photo or spectrogram, ask a typed
question, get a typed answer:

```nu
'IMG_0042.JPG' | gemini noul 'Is there an animal in this photo?'       # 0.93
'IMG_0042.JPG' | gemini choice 'Which animal is this?' [rat mouse possum stoat other empty]
'clip.png' | gemini score 'How clear is the call?' ['no call' 'faint' 'clear' 'loud and clean']
'bat.bmp' | gemini ask {lt: {type: noul, instructions: '...'}, st: {type: noul, instructions: '...'}}
```

`noul` returns a float; `choice`/`score` return the answer record
(`confidence`, `probabilities`, ...); `ask` returns the whole reply (`answers`,
`usage`), with the token counts. The model writes no text, so there is no "why".

The input is a path, image bytes, or a list of either. A list goes in **one**
request; to judge images separately, use `par-each`:

```nu
ls *.JPG | par-each --threads 4 {|f|
  $f.name | gemini choice 'Which animal is this?' [rat possum other empty] | insert name $f.name
}
```

## Rules and example images

```nu
'clip.png' | gemini choice 'Which kiwi is calling?' {
  male: 'high, slow, evenly spaced notes'
  female: 'lower, faster, fuzzier notes'
} --context (open --raw rules.txt) --examples {male: [m1.png m2.png], female: [f1.png f2.png]}
```

`--context` text goes first, then each example under its label, then the images
to judge. The API has no context caching, so rules and examples are billed on
every request.

Other flags: `--resolution` (`low`, `medium`, `high`, `ultra_high`), `--model`
(default `gemini-decision-2`), and on `noul`, `--yes` and `--no` to say what
counts as each.

## Image types

png, jpeg, bmp, webp, gif, tiff and heic, recognised by content. Anything else
is refused.

A **bat recorder bmp** (DOC AR4: 8-bit, 64 pixels on one side) is rendered to png
first: time left to right, 0-88 kHz upwards, background removed, dark = loud,
folded into strips. This is the render from skraml exp48
(`04_render.py --square`). `gemini render` shows it, and `--raw` turns it off:

```nu
'20250117_223854.bmp' | gemini render | save bat.png
```

## From Python, Julia or a shell

`gemini-decide` is the same thing as a plain executable, with JSON on stdout.
On failure it prints the reason on stderr and exits 1.

```sh
gemini-decide noul 'Is there an animal?' IMG_0042.JPG
gemini-decide choice 'Which kiwi?' clip.png -o male,female -e male=m1.png -e female=f1.png --context-file rules.txt
gemini-decide render 20250117_223854.bmp bat.png
```

```python
import json, subprocess

def choice(image, question, options):          # options: list, or dict of name -> description
    r = subprocess.run(["gemini-decide", "choice", question, image, "-o", json.dumps(options)],
                       capture_output=True, text=True)
    if r.returncode: raise RuntimeError(r.stderr.strip())
    return json.loads(r.stdout)                # {"choice": ..., "confidence": ..., "probabilities": {...}}
```

```julia
using JSON
choice(image, question, options) =
    JSON.parse(read(`gemini-decide choice $question $image -o $(JSON.json(options))`, String))
```

An image path of `-` reads the image from stdin.

## Limits

- It reaches one URL, `https://generativelanguage.googleapis.com/v1beta/decisions`
  (compiled in).
- It sends images, never other files, but it will send any image it can read.
- A request is at most 100 MB (the API's limit) and 60 s. Rate limits, server
  errors and dropped connections are retried three times, over about 20 s.

The key is read from `~/.config/gemini/api_key`, falling back to
`$env.GEMINI_API_KEY`.

## Install

Needs Rust and nushell 0.117.x. The plugin protocol is locked to nu's minor
version, so the plugin's `nu-plugin`/`nu-protocol` versions must match your nu.

```nu
cargo install --path . --locked      # installs nu_plugin_gemini and gemini-decide
plugin add ~/.cargo/bin/nu_plugin_gemini
plugin use gemini
```

## License

MIT. See [LICENSE](LICENSE).
