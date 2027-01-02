# A first mu Router fine-tune: plan

Nothing here has been trained. Costs need the user's approval before anything is rented or bought.

## Is it worth it?

Only if a tuned model clearly beats the rules in `src/router.rs` on messages the rules were not written against. The rules take well under 1 ms and no memory; a 0.8B model takes hundreds of MB and much longer.

## Data needed

- `data/routing.v1.jsonl` `dev` is about 140 examples. That is enough to try the pipeline, not to train a model.
- Aim for 3,000 to 10,000 examples, about a quarter Indonesian, human-written or human-reviewed, including many hard negatives (scary words in harmless questions, harmless words in risky requests).
- A new hidden test set of at least 500 examples, written by someone who has seen neither the rules nor the training data.
- Read `data/PROVENANCE.md` first: v1 is model output and needs a terms check before any training.

```bash
python -I tools/local-eval/training/to_chat.py --out train.jsonl    # dev split only
```

## Setup

- Base: a 0.8B instruction model with a license that allows fine-tuning and shipping (for example a Qwen 0.8B; check the exact license first).
- LoRA with `peft` and `transformers`: rank 8 to 16, alpha twice the rank, learning rate about 1e-4, 3 to 5 epochs, stop on a validation slice of the training data. Never tune on a test set.
- Train on the same prompt and JSON answer that `model_eval.py` sends, so what is measured is what was trained.
- Merge the adapter, convert to GGUF, quantise (start with Q4_K_M, check Q8 as well), then run `model_eval.py` and `agent_bench.py` on the quantised file.

## Compare against

1. The rules.
2. Embeddings plus nearest examples or a small classifier.
3. The unmodified small models, with and without few-shot.
4. The Ajax Router, if its license and interface allow running it on the same data.

Same data, same metrics, same machine.

## Gates before shipping

- Under-routing of advanced work no worse than the rules, and at most 2%.
- Exact accuracy at least 5 points above the rules on the hidden test set, in English and in Indonesian separately.
- Valid JSON for every test example.
- p95 latency under 300 ms on the machines mu is meant for, and memory use stated.
- The hard limits stay in code whatever the model says: pins, local only, missing capability, consequential words.

## What this PC can do

Ryzen 5 5600X, 16 GB RAM, Radeon RX 6700 with 10 GB.

- Running and evaluating a quantised 0.8B model: yes.
- LoRA training on the Radeon: not verified, and the RX 6700 is not on AMD's supported list for PyTorch ROCm. Do not count on it.
- LoRA training on the CPU: possible for a pipeline trial with a few hundred examples, slow for thousands.
- A real run: most likely a few hours on a rented NVIDIA GPU with 16 to 24 GB. That costs money and sends the training data off this PC, so ask the user first.
