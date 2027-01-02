# Where this data came from

- **Author:** written by Claude (model `claude-sonnet-5-6`, Anthropic), an AI model, for mu on 2027-01-01. Each example was composed one by one for this file; a short script only added ids and assigned splits.
- **Not used:** no copied or scraped datasets, no real user messages, no personal names of private people, emails, keys or other secrets.
- **Human review:** none yet. Treat the labels as one author's judgement until a person has checked them.
- **License:** MIT, the same as mu.

`jobs.v1.jsonl` gives the rows of `routing.v1.jsonl` marked `advanced` the job Mewstro should choose (`risky` = hard to undo). The labels were written by hand for mu, by the project's rules, before looking at what the code gave. Same split and license as the rows they belong to.

## Before training on it

This is model output. Anthropic's terms limit using its models' output to train other models. **Check the current terms, or replace the data with human-written examples, before training anything on v1.** Using it to evaluate is a different thing from training on it.

## Rules for adding

- Opt-in only: a real message may be added only if the person chose to give it, with anything identifying removed.
- Every example is reviewed by a human before it is merged.
- Never add output of a model whose terms forbid training on it.
- No secrets, names, emails or customer data, also not invented ones that look real.
- Keep `test` texts out of `dev`. A changed or relabelled set gets a new version (`v2`), so old reports stay comparable.

## Splits

`dev` may be read while changing rules or prompts and is the only split the training converter uses. `test` (about 40%, spread over tiers and languages) is for measuring.

## Version history

| Version | Date | Change |
|---|---|---|
| routing.v1 | 2027-01-01 | first set: 238 examples, English and Indonesian |
| tools.v1 | 2027-01-01 | first set: 128 examples |
| jobs.v1 | 2027-01-02 | 103 job labels for routing.v1 |
