# Tokenizer files

Embedded with `include_bytes!` by `src/tokenizer.rs`; used only to estimate input tokens.

| File | Source | License |
|---|---|---|
| `qwen.json` | `Qwen/Qwen3-Coder-30B-A3B-Instruct` `tokenizer.json` | Apache-2.0 |
| `deepseek.json` | `deepseek-ai/DeepSeek-V3.1` `tokenizer.json` (also serves V3 and R1) | MIT |
| `o200k.json` | `Xenova/gpt-4o` `tokenizer.json` (OpenAI `o200k_base`) | MIT |

In the koma client o200k doubles as the default fallback tokenizer for all
non-Qwen/DeepSeek model families (GPT, Claude, Gemini, Grok, Llama, etc.).
