# Local research test, 2 January 2027

Ten questions with checkable answers, asked once per system. PC: RX 6700 10 GB, 16 GB RAM, llama.cpp b13865 (Vulkan), 32k window.

| System | Score of 10 | Median time | Total |
|---|---|---|---|
| Gemini Helium, medium (own web search) | 10 | 17 s | 2.8 min |
| Qwen3.5 9B in Pi, set up as mu does | 10 | 44 s | 8.8 min |
| Ajax 9B in Pi, set up as mu does | 9 | 39 s | 24.2 min |
| Ajax 9B in Odysseus, with router and vision | 6.5 | 193 s | 45.8 min |
| Qwen3.5 9B in Odysseus, web tools only | 5 | 73 s | 16.3 min |

Questions: highest mountain of Tajikistan and its old name; PEP 572 authors and date; newest Rust; Surabaya 2020 census; RFCs replaced by RFC 9110; Nobel Literature 2025 and first novel; **false premise:** Van Gogh's Prix de Rome; **no answer exists:** OpenAI share price on the NYSE; Suramadu or Øresund bridge; newest Node.js LTS. Expected answers were checked on official pages, Wikipedia for some.

Lost points
- Ajax, mu setup: OpenAI question, 32 tool calls until the 10 minute limit. Van Gogh took 35 calls and 9.7 minutes, but was right.
- Ajax, Odysseus: both trick questions ran into the limit, no Surabaya number (said so honestly), length of the whole Øresund link given as the bridge (half a point).
- Qwen, Odysseus: four runs ended with "The model ended without a visible answer" (cause not found), and one wrong, rounded Surabaya number given as the answer.

Sources: in the mu setup Ajax opened 13 of the 15 pages it cited, Qwen 14 of 20. The rest may have been seen as search results; that wasn't recorded.

Limits
- Ten questions, one run each: 9 against 10 is no real difference. The long loops on trick questions are the clearer signal.
- Run through Pi with mu's local add-on, not in the mu window. mu has no web search for local models; a small search and page reader was added for the test.
- The Odysseus numbers don't compare directly with the mu ones: Wikipedia refused its page reader and its searches came back empty more often. DuckDuckGo blocked this PC, so a test copy used Mojeek, Yahoo and Brave.
- Scoring was only partly blind: names were hidden, but Gemini's links and the stopped runs were recognisable, and the scorer had already read Ajax's Odysseus answers.
- An earlier Odysseus round was thrown out (Ajax without its vision file, Qwen with all 87 tools, failing searches).

Outcome: Ajax gets no job in mu. Gemini Helium stays first for research. Qwen3.5 9B is good enough to be the private, free option once mu has web tools for local models.
