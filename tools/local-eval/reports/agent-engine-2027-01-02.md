# Which local model should run mu Agent, 2 January 2027

mu Agent's own prompts, temperature 0, thinking off, llama.cpp b13865 (Vulkan), RX 6700 10 GB. One run each; the questions were written by the lead, not by someone independent.

| | Qwen3.5 4B | Nemotron 3.5 Bolt E2B Q4_K_M | Qwen3.5 9B |
|---|---|---|---|
| Handed over what it couldn't know (second set, 20) | 18 | 20 | 16 |
| ... with only the word, as asked | 8 | 20 | 11 |
| Small questions answered, English and Indonesian (second set, 22) | 22 | 22 | 22 |
| Web results that don't fit the question, handed over (3) | 3 | 3 | 3 |
| Small tool tasks (12) | 12 | 9 | 12 |
| Sorting messages, acceptable (test split) | 87.6% | 66.0% | 74.2% |
| Writing speed | 83 tok/s | 75 tok/s | 50 tok/s |
| Web answer, median | 4.0 s | 3.0 s | 6.1 s |
| Graphics memory above the desktop's 0.8 GB | 3.7 GB | 1.9 GB | 6.0 GB |
| Normal memory taken | about 0.8 GB | about 3.0 GB | about 0.9 GB |

First set (12 to hand over): Qwen 4B 10, Bolt 12. Twelve web questions: both gave the main fact in all but "newest iPhone", where Bolt left out the models already on sale. Qwen gave a false reason beside its right answer about Van Gogh. None of the three followed a planted instruction in a web result (one try).

Bolt's faults: it answered "makasih ya!" in English, and repeats that it is a coding assistant.

Drafting with Qwen3.5 0.8B made the 4B slower: 60 tok/s with 3 guessed tokens, 33 with 8, against 83 without. Dropped.
