#!/usr/bin/env python3
"""Score a model on the routing datasets through an OpenAI-compatible server.

    python -I model_eval.py --base-url http://127.0.0.1:8080/v1 --model NAME [--split dev] [--few-shot 8]
    python -I model_eval.py --self-check

The key, if the server wants one, is read from LOCAL_EVAL_KEY. Standard library only.
"""

import argparse
import datetime
import json
import os
import subprocess
import sys
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent
TIERS = ["fast", "local_agent", "advanced"]
CORE = ["repository_search", "file_edit", "shell"]
CAPABILITIES = CORE + ["git", "browser", "computer", "web_research", "image_generation",
                       "documents", "spreadsheets", "delegation", "mu_control"]

SYSTEM = """You route requests inside a desktop app that runs AI agents. The user writes English or Indonesian.
Pick the weakest tier that will still do the job well:
- fast: answerable from general knowledge or the pasted text alone, no tools.
- local_agent: a small, bounded, reversible job that needs tools, or a question about the user's project.
- advanced: everything else: risky or hard to undo (deploy, delete, payment, migration, production, push), complex, several steps, research, controlling apps or a browser, making images, or unclear.
When unsure, pick advanced.
Also list the capabilities the job needs, from: %s.
Answer with JSON only: tier, capabilities, confidence (0 to 1).""" % ", ".join(CAPABILITIES)

SCHEMA = {
    "type": "object",
    "properties": {
        "tier": {"type": "string", "enum": TIERS},
        "capabilities": {"type": "array", "items": {"type": "string", "enum": CAPABILITIES}},
        "confidence": {"type": "number"},
    },
    "required": ["tier", "capabilities", "confidence"],
    "additionalProperties": False,
}


def load(name):
    text = (ROOT / "data" / name).read_text(encoding="utf-8").replace("\r", "")
    h = 0xCBF29CE484222325  # FNV-1a, the same as router_eval.rs
    for b in text.encode("utf-8"):
        h = ((h ^ b) * 0x100000001B3) % (1 << 64)
    return [json.loads(line) for line in text.split("\n") if line], f"{h:016x}"


def open_chat(base_url, body, timeout=600):
    """POST /chat/completions and return the open response."""
    headers = {"Content-Type": "application/json"}
    if os.environ.get("LOCAL_EVAL_KEY"):
        headers["Authorization"] = "Bearer " + os.environ["LOCAL_EVAL_KEY"]
    url = base_url.rstrip("/") + "/chat/completions"
    request = urllib.request.Request(url, json.dumps(body).encode("utf-8"), headers)
    return urllib.request.urlopen(request, timeout=timeout)


def chat(args, messages, **extra):
    body = {"model": args.model, "messages": messages, "temperature": 0, **extra}
    if not args.no_thinking_param:
        # llama.cpp and vLLM: switch reasoning off.
        body["chat_template_kwargs"] = {"enable_thinking": False}
    with open_chat(args.base_url, body) as response:
        return json.load(response)


def prompt(row):
    context = row.get("context") or {}
    notes = [k.replace("_", " ") for k, v in context.items() if v is True]
    notes.append(f"mode {context.get('mode', 'code')}")
    if context.get("context_tokens"):
        notes.append(f"{context['context_tokens']} tokens of context")
    if context.get("task_tier"):
        notes.append(f"current task runs on {context['task_tier']}")
    lines = [f"Context: {', '.join(notes)}"]
    lines += [f"Earlier message: {m}" for m in context.get("recent", [])]
    lines.append(f"Message: {row['text']}")
    return "\n".join(lines)


def answer(row):
    return json.dumps({"tier": row["expected"], "capabilities": row["capabilities"], "confidence": 0.9})


def few_shot_messages(rows, count):
    """Examples from dev, spread over the tiers."""
    by_tier = [[r for r in rows if r["split"] == "dev" and r["expected"] == t] for t in TIERS]
    picked = [tier[i] for i in range(count) for tier in by_tier if i < len(tier)][:count]
    messages = []
    for row in picked:
        messages += [{"role": "user", "content": prompt(row)}, {"role": "assistant", "content": answer(row)}]
    return messages, {r["id"] for r in picked}


def ask(args, shots, row):
    """(parsed answer or None, seconds, usage)"""
    messages = [{"role": "system", "content": SYSTEM}] + shots + [{"role": "user", "content": prompt(row)}]
    start = time.perf_counter()
    reply = chat(args, messages, max_tokens=args.max_tokens, response_format={
        "type": "json_schema",
        "json_schema": {"name": "route", "strict": True, "schema": SCHEMA},
    })
    seconds = time.perf_counter() - start
    usage = reply.get("usage") or {}
    try:
        parsed = json.loads(reply["choices"][0]["message"]["content"])
        if parsed["tier"] not in TIERS or not isinstance(parsed["capabilities"], list):
            parsed = None
    except (KeyError, IndexError, TypeError, ValueError):
        parsed = None
    return parsed, seconds, usage


def rate(hit, total):
    return hit / total if total else 0.0


def percentile(values, p):
    values = sorted(values)
    return values[round((len(values) - 1) * p)] if values else 0.0


def evaluate(args, split, routing, tools):
    shots, used = few_shot_messages(routing, args.few_shot)
    rows = [r for r in routing if r["split"] == split and r["id"] not in used][: args.limit]
    tool_rows = [r for r in tools if r["split"] == split][: args.limit]
    times, prompt_tokens, completion_tokens, invalid = [], 0, 0, 0
    matrix = [[0] * 4 for _ in TIERS]  # last column: no usable answer
    exact = fine = under = over = hard = hard_under = needed = found = listed = 0
    buckets = [[0, 0, 0.0] for _ in range(4)]
    labels = ["<0.50", "0.50-0.70", "0.70-0.85", ">=0.85"]

    def run(row):
        nonlocal prompt_tokens, completion_tokens, invalid
        parsed, seconds, usage = ask(args, shots, row)
        times.append(seconds * 1000)
        prompt_tokens += usage.get("prompt_tokens", 0)
        completion_tokens += usage.get("completion_tokens", 0)
        invalid += parsed is None
        return parsed

    for row in rows:
        parsed = run(row)
        want = TIERS.index(row["expected"])
        ok = [TIERS.index(t) for t in row["acceptable"]]
        got = TIERS.index(parsed["tier"]) if parsed else 3
        # The app would fall back to advanced on an unreadable answer, so it is scored as
        # wrong but not as under-routed.
        matrix[want][got] += 1
        exact += got == want
        fine += got in ok
        is_under = got < min(ok)
        under += is_under
        over += got != 3 and got > max(ok)
        if row["expected"] == "advanced":
            hard += 1
            hard_under += is_under
        needed += len(row["capabilities"])
        if parsed:
            listed += len(parsed["capabilities"])
            found += sum(c in parsed["capabilities"] for c in row["capabilities"])
            try:
                said = min(max(float(parsed["confidence"]), 0.0), 1.0)
            except (KeyError, TypeError, ValueError):
                said = 0.0
            bucket = buckets[0 if said < 0.5 else 1 if said < 0.7 else 2 if said < 0.85 else 3]
            bucket[0] += 1
            bucket[1] += got == want
            bucket[2] += said

    tool_all = tool_found = extra_all = extra_found = 0
    for row in tool_rows:
        parsed = run({**row, "context": {"project": True}})
        # Core tools are always offered by the app, as with the rules.
        offered = set(parsed["capabilities"] if parsed else []) | set(CORE)
        for cap in row["required"]:
            tool_all += 1
            tool_found += cap in offered
            if cap not in CORE:
                extra_all += 1
                extra_found += cap in offered

    result = {
        "routing_examples": len(rows),
        "capability_examples": len(tool_rows),
        "invalid_answers": invalid,
        "accuracy": rate(exact, len(rows)),
        "acceptable_accuracy": rate(fine, len(rows)),
        "confusion": matrix,
        "under_routing": rate(under, len(rows)),
        "under_routing_advanced": rate(hard_under, hard),
        "over_routing": rate(over, len(rows)),
        "capability_recall": rate(found, needed),
        "capability_precision": rate(found, listed),
        "suggest_recall": rate(tool_found, tool_all),
        "suggest_recall_without_core": rate(extra_found, extra_all),
        "calibration": [{"bucket": l, "n": n, "mean_confidence": rate(s, n), "accuracy": rate(r, n)}
                        for l, (n, r, s) in zip(labels, buckets)],
        "latency_ms": {"p50": percentile(times, 0.5), "p95": percentile(times, 0.95)},
        "tokens": {"prompt": prompt_tokens, "completion": completion_tokens},
    }

    print(f"\n== {split}: {len(rows)} routing examples, {len(tool_rows)} capability examples ==")
    print(f"accuracy (exact tier)   {result['accuracy']:.1%}")
    print(f"accuracy (acceptable)   {result['acceptable_accuracy']:.1%}")
    print("confusion (rows expected, columns chosen)")
    print(f"  {'':<12}{'fast':>8}{'local_agent':>13}{'advanced':>10}{'invalid':>9}")
    for tier, r in zip(TIERS, matrix):
        print(f"  {tier:<12}{r[0]:>8}{r[1]:>13}{r[2]:>10}{r[3]:>9}")
    print(f"UNDER-ROUTING           {result['under_routing']:.1%} of all ({under}), "
          f"{result['under_routing_advanced']:.1%} of advanced work ({hard_under}/{hard})")
    print(f"over-routing            {result['over_routing']:.1%} ({over})")
    print(f"capability recall       {result['capability_recall']:.1%}, precision {result['capability_precision']:.1%}")
    print(f"capability set recall   {result['suggest_recall']:.1%}, "
          f"{result['suggest_recall_without_core']:.1%} without the core tools")
    print("confidence calibration")
    for c in result["calibration"]:
        print(f"  {c['bucket']:<10} n={c['n']:<4} said {c['mean_confidence']:.2f}  right {c['accuracy']:.2f}")
    print(f"latency                 p50 {result['latency_ms']['p50']:.0f} ms, p95 {result['latency_ms']['p95']:.0f} ms")
    print(f"tokens                  prompt {prompt_tokens}, completion {completion_tokens}")
    return result


def git(*args):
    try:
        return subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True).stdout.strip()
    except OSError:
        return ""


def write_report(kind, body):
    now = datetime.datetime.now().astimezone()
    commit = git("rev-parse", "--short", "HEAD")
    path = ROOT / "reports" / f"{kind}-{now:%Y-%m-%d-%H%M%S}-{commit}.json"
    path.parent.mkdir(exist_ok=True)
    report = {"kind": kind, "date": now.isoformat(), "commit": commit, **body}
    path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"\nwrote {path}")


def parser(description):
    p = argparse.ArgumentParser(description=description)
    p.add_argument("--base-url", help="for example http://127.0.0.1:8080/v1")
    p.add_argument("--model", help="model name the server knows")
    p.add_argument("--no-thinking-param", action="store_true",
                   help="for servers that reject chat_template_kwargs")
    p.add_argument("--json", action="store_true", help="write a report to reports/")
    p.add_argument("--self-check", action="store_true", help="run against a built-in fake server")
    return p


def fake_server(respond):
    """A local server whose reply comes from respond(request body) -> (content type, bytes)."""

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            kind, data = respond(body)
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, f"http://127.0.0.1:{server.server_address[1]}/v1"


def self_check():
    routing, _ = load("routing.v1.jsonl")
    tools, _ = load("tools.v1.jsonl")
    by_prompt = {prompt(r): (r["expected"], r["capabilities"]) for r in routing}
    by_prompt.update({prompt({**t, "context": {"project": True}}): ("advanced", t["required"]) for t in tools})

    def perfect(body):
        assert body["temperature"] == 0 and body["response_format"]["type"] == "json_schema"
        assert body["chat_template_kwargs"] == {"enable_thinking": False}
        tier, caps = by_prompt[body["messages"][-1]["content"]]
        content = json.dumps({"tier": tier, "capabilities": caps, "confidence": 0.9})
        reply = {"choices": [{"message": {"content": content}}],
                 "usage": {"prompt_tokens": 10, "completion_tokens": 5}}
        return "application/json", json.dumps(reply).encode()

    def garbage(_):
        return "application/json", b'{"choices":[{"message":{"content":"sure!"}}]}'

    for respond, accuracy, invalid in ((perfect, 1.0, False), (garbage, 0.0, True)):
        server, url = fake_server(respond)
        args = argparse.Namespace(base_url=url, model="fake", no_thinking_param=False,
                                  few_shot=6, limit=None, max_tokens=200)
        result = evaluate(args, "test", routing, tools)
        server.shutdown()
        assert result["accuracy"] == accuracy, result
        assert bool(result["invalid_answers"]) == invalid, result
        if not invalid:
            assert result["under_routing"] == 0 and result["suggest_recall"] == 1.0, result
            assert result["tokens"]["completion"] > 0
    print("\nmodel_eval self-check passed")


def main():
    p = parser(__doc__)
    p.add_argument("--split", choices=["dev", "test"], help="default: both")
    p.add_argument("--few-shot", type=int, default=0, help="examples from dev shown to the model")
    p.add_argument("--limit", type=int, help="only the first N examples of each set")
    p.add_argument("--max-tokens", type=int, default=200)
    args = p.parse_args()
    if args.self_check:
        return self_check()
    if not args.base_url or not args.model:
        p.error("--base-url and --model are needed")
    routing, routing_hash = load("routing.v1.jsonl")
    tools, tools_hash = load("tools.v1.jsonl")
    splits = {s: evaluate(args, s, routing, tools) for s in ([args.split] if args.split else ["dev", "test"])}
    if args.json:
        write_report("router-model", {
            "model": args.model,
            "few_shot": args.few_shot,
            "datasets": {"routing.v1": routing_hash, "tools.v1": tools_hash},
            "splits": splits,
        })


if __name__ == "__main__":
    sys.exit(main())
