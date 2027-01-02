#!/usr/bin/env python3
"""Turn the routing data into chat-format training examples. Uses the dev split ONLY.

    python -I to_chat.py [--out train.jsonl]
"""

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import model_eval


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--out", help="file to write; default: standard output")
    args = p.parse_args()
    rows, _ = model_eval.load("routing.v1.jsonl")
    lines = [json.dumps({"messages": [
        {"role": "system", "content": model_eval.SYSTEM},
        {"role": "user", "content": model_eval.prompt(r)},
        {"role": "assistant", "content": model_eval.answer(r)},
    ]}, ensure_ascii=False) for r in rows if r["split"] == "dev"]
    text = "\n".join(lines) + "\n"
    if args.out:
        Path(args.out).write_text(text, encoding="utf-8")
        print(f"{len(lines)} examples written to {args.out}")
    else:
        sys.stdout.buffer.write(text.encode("utf-8"))


if __name__ == "__main__":
    main()
