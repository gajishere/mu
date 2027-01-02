# Local model evaluation

Checks how mu picks a model for a message. Everything here is offline or talks only to the server you name. Nothing is wired into the app.

| File | What it is |
|---|---|
| `data/routing.v1.jsonl` | 238 messages with the tier that should answer each, split `dev` / `test` |
| `data/tools.v1.jsonl` | 128 messages with the capabilities each one needs |
| `data/PROVENANCE.md` | where the data came from and how to add to it |
| `../../src/router.rs` | the rule router being scored |
| `../../examples/router_eval.rs` | scores the rules |
| `model_eval.py` | scores a model on the same data |
| `agent_bench.py` | speed and 12 small tool-calling tasks |
| `training/` | plan and converter for a first fine-tune |
| `reports/` | saved results |

## Tiers

- `fast`: answerable from general knowledge or the pasted text, no tools.
- `local_agent`: a small, bounded, reversible job that needs tools, or a question about the project.
- `advanced`: everything else: hard to undo, complex, several steps, research, controlling apps or a browser, images, or unclear.

The number that matters most is **under-routing**: work sent to a tier weaker than every acceptable one. A wrong "easy" costs far more than a wrong "hard".

## Score the rules

```bash
cargo run --example router_eval                      # dev and test
cargo run --example router_eval -- --json            # also writes reports/
cargo run --example router_eval -- --errors dev      # lists the misses
```

Change rules after looking at `dev` only. Once a `test` miss has shaped a rule, that split no longer measures anything: add new test examples.

The same author wrote the rules and both splits, so even the `test` numbers are optimistic. Real messages will score lower.

## Score a model

Start any OpenAI-compatible server yourself, then:

```bash
python -I tools/local-eval/model_eval.py --base-url http://127.0.0.1:8080/v1 --model NAME --json
python -I tools/local-eval/model_eval.py --base-url URL --model NAME --few-shot 9 --split test
python -I tools/local-eval/agent_bench.py --base-url URL --model NAME --json
```

Set `LOCAL_EVAL_KEY` if the server wants a key. The scripts ask for a fixed JSON shape, temperature 0 and thinking off (`chat_template_kwargs`, understood by llama.cpp and vLLM); add `--no-thinking-param` for a server that rejects it. Few-shot examples come from `dev` only, and those are left out of the scoring.

Both scripts test themselves against a built-in fake server: `--self-check`.
