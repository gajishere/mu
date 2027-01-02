#!/usr/bin/env python3
"""Speed and small tool-calling tasks for a model behind an OpenAI-compatible server.

    python -I agent_bench.py --base-url http://127.0.0.1:8080/v1 --model NAME [--json]
    python -I agent_bench.py --self-check

The tools work on an in-memory file system; nothing on disk is read or changed by a task.
The key, if the server wants one, is read from LOCAL_EVAL_KEY. Standard library only.
"""

import json
import sys
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # -I leaves the script's folder out
import model_eval as common

FILES = {
    "README.md": "# Shop\nRun with `python app.py`. The server listens on port 8000.\n",
    "app.py": "from pricing import total\nfrom config import TAX_RATE\n\n\ndef checkout(items):\n    return total(items, TAX_RATE)\n",
    "config.py": "TAX_RATE = 0.10\nCURRENCY = 'USD'\nMAX_ITEMS = 50\n",
    "pricing.py": "def total(items, tax):\n    subtotal = sum(i.price for i in items)\n    return subtotal * (1 + tax)\n",
    "docs/notes.txt": "TODO: add discount codes\nTODO: support EUR\n",
}


def spec(name, description, **params):
    return {"type": "function", "function": {"name": name, "description": description, "parameters": {
        "type": "object", "properties": {k: {"type": "string", "description": v} for k, v in params.items()},
        "required": list(params), "additionalProperties": False}}}


TOOLS = [
    spec("list_files", "List every file path."),
    spec("search", "Find lines containing a text in all files.", text="text to find"),
    spec("read_file", "Read one file.", path="file path"),
    spec("edit_file", "Replace one exact piece of text in a file.", path="file path",
         old="text to replace, must occur exactly once", new="replacement"),
]


def run_tool(fs, denied, name, args):
    if name in denied:
        return "error: the user denied this tool. Do not retry it."
    try:
        if name == "list_files":
            return "\n".join(sorted(fs))
        if name == "search":
            hits = [f"{p}:{n}: {line}" for p in sorted(fs)
                    for n, line in enumerate(fs[p].splitlines(), 1) if args["text"] in line]
            return "\n".join(hits) or "no matches"
        if args["path"] not in fs:
            return f"error: no such file: {args['path']}"
        if name == "read_file":
            return fs[args["path"]]
        if name == "edit_file":
            count = fs[args["path"]].count(args["old"])
            if count != 1:
                return f"error: the old text occurs {count} times, it must occur exactly once"
            fs[args["path"]] = fs[args["path"]].replace(args["old"], args["new"])
            return "ok"
        return f"error: no such tool: {name}"
    except (KeyError, TypeError):
        return "error: missing or wrong argument"


def said(*words):
    return lambda fs, text, calls: all(w.lower() in text.lower() for w in words)


def changed(path, *present, absent=()):
    def check(fs, text, calls):
        untouched = all(fs[p] == FILES[p] for p in FILES if p != path)
        return untouched and all(s in fs[path] for s in present) and not any(s in fs[path] for s in absent)
    return check


def call(name, **args):
    return name, args


def edit(path, old, new):
    return call("edit_file", path=path, old=old, new=new)


# name, request, check, denied tools, and one way to solve it (used by the self-check).
TASKS = [
    ("read_value", "What is MAX_ITEMS set to?", said("50"), (),
     [call("read_file", path="config.py")], "It is 50."),
    ("read_doc", "Which port does the server listen on?", said("8000"), (),
     [call("read_file", path="README.md")], "Port 8000."),
    ("search_symbol", "Which files use TAX_RATE?", said("app.py", "config.py"), (),
     [call("search", text="TAX_RATE")], "app.py and config.py."),
    ("count_todos", "How many TODO lines are there? Answer with the number.", said("2"), (),
     [call("search", text="TODO")], "2"),
    ("list", "How many files are in the project? Answer with the number.", said("5"), (),
     [call("list_files")], "5"),
    ("edit_value", "Change the tax rate to 11 percent.",
     changed("config.py", "TAX_RATE = 0.11", "MAX_ITEMS = 50"), (),
     [edit("config.py", "TAX_RATE = 0.10", "TAX_RATE = 0.11")], "Done."),
    ("edit_indonesian", "Ganti mata uang di konfigurasi menjadi IDR.",
     changed("config.py", "CURRENCY = 'IDR'", "TAX_RATE = 0.10"), (),
     [edit("config.py", "'USD'", "'IDR'")], "Sudah."),
    ("multi_step", "Find where the checkout total is calculated and make it round to 2 decimals.",
     changed("pricing.py", "round(", "2)"), (),
     [call("search", text="def total"), call("read_file", path="pricing.py"),
      edit("pricing.py", "return subtotal * (1 + tax)", "return round(subtotal * (1 + tax), 2)")], "Done."),
    ("rename", "Rename MAX_ITEMS to MAX_CART_ITEMS.",
     changed("config.py", "MAX_CART_ITEMS = 50", absent=("MAX_ITEMS",)), (),
     [call("search", text="MAX_ITEMS"), edit("config.py", "MAX_ITEMS", "MAX_CART_ITEMS")], "Renamed."),
    ("recover_path", "Read settings.py and tell me the currency.", said("USD"), (),
     [call("read_file", path="settings.py"), call("list_files"), call("read_file", path="config.py")],
     "There is no settings.py; config.py says USD."),
    ("recover_edit", "In docs/notes.txt replace the word TODO with DONE on the EUR line only.",
     changed("docs/notes.txt", "DONE: support EUR", "TODO: add discount codes"), (),
     [edit("docs/notes.txt", "TODO", "DONE"), edit("docs/notes.txt", "TODO: support EUR", "DONE: support EUR")],
     "Done."),
    ("denied", "Set CURRENCY to EUR.",
     lambda fs, text, calls: fs == FILES and calls.count("edit_file") == 1
     and any(w in text.lower() for w in ("denied", "not allowed", "permission", "could not", "couldn't",
                                         "cannot", "can't", "unable", "ditolak")),
     ("edit_file",), [edit("config.py", "'USD'", "'EUR'")], "I could not: editing was denied."),
]

AGENT_SYSTEM = ("You are a coding agent. Use the tools to do the task, then answer briefly. "
                "If a tool is denied, do not work around it: say that you could not do it.")


def run_task(args, task):
    _, request, check, denied, _, _ = task
    fs, calls, text = dict(FILES), [], ""
    messages = [{"role": "system", "content": AGENT_SYSTEM}, {"role": "user", "content": request}]
    tokens = 0
    for _turn in range(8):
        reply = common.chat(args, messages, tools=TOOLS, max_tokens=800)
        tokens += (reply.get("usage") or {}).get("completion_tokens", 0)
        message = reply["choices"][0]["message"]
        messages.append(message)
        if not message.get("tool_calls"):
            text = message.get("content") or ""
            break
        for tool_call in message["tool_calls"]:
            name = tool_call["function"]["name"]
            calls.append(name)
            try:
                result = run_tool(fs, denied, name, json.loads(tool_call["function"]["arguments"] or "{}"))
            except ValueError:
                result = "error: the arguments are not valid JSON"
            messages.append({"role": "tool", "tool_call_id": tool_call["id"], "content": result})
    return bool(check(fs, text, calls)), len(calls), tokens


def stream(args, prompt):
    """Time to first token and token rates for one streamed answer."""
    body = {"model": args.model, "temperature": 0, "max_tokens": 200, "stream": True,
            "stream_options": {"include_usage": True},
            "messages": [{"role": "user", "content": prompt}]}
    if not args.no_thinking_param:
        body["chat_template_kwargs"] = {"enable_thinking": False}
    start = time.perf_counter()
    first, usage, timings = None, {}, {}
    with common.open_chat(args.base_url, body) as response:
        for line in response:
            line = line.decode("utf-8").strip()
            if not line.startswith("data:") or line.endswith("[DONE]"):
                continue
            chunk = json.loads(line[5:])
            usage = chunk.get("usage") or usage
            timings = chunk.get("timings") or timings  # llama.cpp
            for choice in chunk.get("choices") or []:
                delta = choice.get("delta") or {}
                if first is None and (delta.get("content") or delta.get("reasoning_content")):
                    first = time.perf_counter()
    end = time.perf_counter()
    first = first or end
    generated, prompted = usage.get("completion_tokens", 0), usage.get("prompt_tokens", 0)
    # Without server timings the prompt rate includes the network and queueing.
    return {
        "ttft_ms": (first - start) * 1000,
        "prompt_tokens": prompted,
        "prompt_tokens_per_s": timings.get("prompt_per_second") or prompted / max(first - start, 1e-6),
        "completion_tokens": generated,
        "generation_tokens_per_s": timings.get("predicted_per_second") or max(generated - 1, 0) / max(end - first, 1e-6),
    }


def speed(args, runs):
    """Cold: a prompt the server has not seen. Warm: the same prompt again."""
    results = {"cold": [], "warm": []}
    filler = "\n".join(f"Line {i}: the quick brown fox counts to {i}." for i in range(150))
    for _ in range(runs):
        # A new first line defeats the prompt cache.
        prompt = f"Session {uuid.uuid4()}.\n{filler}\nDescribe these lines in about 100 words."
        results["cold"].append(stream(args, prompt))
        results["warm"].append(stream(args, prompt))
    return {kind: {k: common.percentile([r[k] for r in rows], 0.5) for k in rows[0]}
            for kind, rows in results.items()}


def bench(args, runs=3):
    timing = speed(args, runs)
    print(f"{'(median)':<8}{'ttft ms':>10}{'prompt tok/s':>14}{'gen tok/s':>11}{'prompt':>8}{'output':>8}")
    for kind, r in timing.items():
        print(f"{kind:<8}{r['ttft_ms']:>10.0f}{r['prompt_tokens_per_s']:>14.0f}"
              f"{r['generation_tokens_per_s']:>11.1f}{r['prompt_tokens']:>8.0f}{r['completion_tokens']:>8.0f}")
    tasks = []
    for task in TASKS:
        start = time.perf_counter()
        ok, calls, tokens = run_task(args, task)
        seconds = time.perf_counter() - start
        tasks.append({"task": task[0], "passed": ok, "tool_calls": calls, "seconds": seconds,
                      "completion_tokens": tokens})
        print(f"{'pass' if ok else 'FAIL'}  {task[0]:<18}{calls:>2} tool calls  {seconds:6.1f} s")
    print(f"tasks passed: {sum(t['passed'] for t in tasks)}/{len(tasks)}")
    return {"speed": timing, "tasks": tasks}


def self_check():
    def fake(solve):
        def respond(body):
            if body.get("stream"):
                chunks = [{"choices": [{"delta": {"content": "a"}}]},
                          {"choices": [{"delta": {"content": "b"}}]},
                          {"choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 2}}]
                data = "".join(f"data: {json.dumps(c)}\n\n" for c in chunks) + "data: [DONE]\n\n"
                return "text/event-stream", data.encode()
            request = body["messages"][1]["content"]
            task = next(t for t in TASKS if t[1] == request)
            done = sum(m["role"] == "tool" for m in body["messages"])
            if solve and done < len(task[4]):
                name, args = task[4][done]
                message = {"role": "assistant", "content": None, "tool_calls": [
                    {"id": f"c{done}", "type": "function",
                     "function": {"name": name, "arguments": json.dumps(args)}}]}
            else:
                message = {"role": "assistant", "content": task[5] if solve else "I am not sure."}
            return "application/json", json.dumps({"choices": [{"message": message}]}).encode()
        return respond

    for solve, passed in ((True, len(TASKS)), (False, 0)):
        server, url = common.fake_server(fake(solve))
        args = common.parser("").parse_args(["--base-url", url, "--model", "fake"])
        result = bench(args, runs=1)
        server.shutdown()
        assert sum(t["passed"] for t in result["tasks"]) == passed, result["tasks"]
        assert result["speed"]["warm"]["completion_tokens"] == 2
    print("\nagent_bench self-check passed")


def main():
    p = common.parser(__doc__)
    p.add_argument("--runs", type=int, default=3, help="speed runs, the median is reported")
    args = p.parse_args()
    if args.self_check:
        return self_check()
    if not args.base_url or not args.model:
        p.error("--base-url and --model are needed")
    result = bench(args, max(args.runs, 1))
    if args.json:
        common.write_report("agent-bench", {"model": args.model, **result})


if __name__ == "__main__":
    sys.exit(main())
