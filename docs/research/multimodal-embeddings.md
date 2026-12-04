# Multimodal search with EmbeddingGemma 2 (research, 2026-12-04)

EmbeddingGemma 2 is already multimodal. `google/embeddinggemma-2` is a 740M-parameter model: a 270M text part, a 170M vision encoder and a 300M audio encoder. It maps text, images, video and audio into one 768-d space. License: Apache-2.0. Estonian is not named among its languages and needs its own evaluation.
Sources: https://huggingface.co/google/embeddinggemma-2, https://developers.googleblog.com/en/embeddinggemma-2-the-developer-guide/

## Files (`ggml-org/embeddinggemma-2-GGUF`)
- `embeddinggemma-2-Q8_0.gguf`: 310 MB. The text part, which we already use.
- `mmproj-embeddinggemma-2-Q8_0.gguf`: 555 MB. Holds the vision and audio encoders, and is required for images. There is no vision-only projector.
- Avoid F16, which can produce NaNs. Use Q8_0, BF16 or F32.

## llama.cpp
- Model support arrived in PR #30054 (b11452). Typed media input to `/v1/embeddings` arrived in PR #29556 (b11240). b11461 has both, and image embeddings were confirmed working on b11457 (issue #30082).
- **Bump the pin to at least b11619.** That build fixes pooled-embedding memory growth (#30398) and flash-attention padding (#30416, #30255, #30445, #30461).
- Flags:
  ```
  llama-server -m embeddinggemma-2-Q8_0.gguf --mmproj mmproj-embeddinggemma-2-Q8_0.gguf --embeddings -np 1 -c 2048 -b 2048 -ub 2048 --image-max-tokens 280
  ```
  `-ub` must be at least the longest input, because the model is non-causal.
- Request shape:
  ```json
  POST /v1/embeddings
  {"input":[{"content":[{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,..."}}]},
            "task: search result | query: arve Telia 2025"]}
  ```
  - **Pitfall:** `/embedding` with `image_data` returns a text-only vector with status 200, so every image gets the same vector.
  - Text needs our prefixes (`task: search result | query: …` for queries, `title: … | text: …` for documents). Images take no prefix.

## Practical notes
- Memory: about 0.9 GB of weights at Q8.
- Downscale images to about 1024 px on the long side before sending.
- Cross-modal cosine scores run lower (about 0.73) than text-to-text ones, so rank or calibrate image hits separately.
- Issue #30195: some images took far more than 280 tokens. Test this on our build.
- Adding images keeps existing text vectors valid. Only image files need embedding.
- Scanned PDFs and images inside documents have to be rasterized or extracted before they can be sent.
