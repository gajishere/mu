#!/usr/bin/env node
/**
 * mu's PreToolUse hook for Claude Code stages (written to mu's config dir and loaded with
 * `--settings`). Claude runs it before every tool call; it hands the call to the mu stage that
 * started Claude (MU_CLAUDE_HOOK_URL / MU_CLAUDE_HOOK_TOKEN) and prints mu's answer: allow, deny,
 * or nothing. mu decides with its own policy and may show an approval card first.
 *
 * Fails closed: without the variables, or if mu cannot be reached, it prints nothing and Claude
 * falls back to its own permission rules (which, under `-p`, refuse anything that would prompt).
 */
import * as http from "node:http";

const url = process.env.MU_CLAUDE_HOOK_URL;
const token = process.env.MU_CLAUDE_HOOK_TOKEN;

function readStdin() {
	return new Promise((resolve) => {
		let data = "";
		process.stdin.setEncoding("utf8");
		process.stdin.on("data", (c) => (data += c));
		process.stdin.on("end", () => resolve(data));
		process.stdin.on("error", () => resolve(data));
	});
}

async function main() {
	const input = await readStdin();
	if (!url || !token) return;
	const target = new URL(url);
	const body = Buffer.from(input || "{}", "utf8");
	const reply = await new Promise((resolve) => {
		const req = http.request(
			{
				hostname: target.hostname,
				port: target.port,
				path: target.pathname,
				method: "POST",
				headers: {
					"Content-Type": "application/json",
					"Content-Length": body.length,
					"X-Mu-Token": token,
				},
			},
			(res) => {
				let out = "";
				res.setEncoding("utf8");
				res.on("data", (c) => (out += c));
				res.on("end", () => resolve(res.statusCode === 200 ? out : ""));
			},
		);
		// No client timeout: the answer may wait on a person. mu ends the wait when the run stops.
		req.on("error", () => resolve(""));
		req.write(body);
		req.end();
	});
	if (reply.trim()) process.stdout.write(reply);
}

main().catch(() => {});
