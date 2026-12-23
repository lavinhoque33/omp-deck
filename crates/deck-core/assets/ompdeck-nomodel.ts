// ompdeck-nomodel.ts — OmpDeck helper: a model that stands in for a session's own while omp works on the session's file.
// Run headless: omp --mode rpc --resume <file> -e <path> --model ompdeck-placeholder/none
// omp refuses to open a session without a UI when it no longer knows the session's saved model (provider logged out,
// disabled or removed). Moving or forking a session asks no model anything, so any model lets omp open it. A model named
// with --model is not written into the session: it keeps its own. The address is never contacted (port 9 = discard).
export default function ompdeckNoModel(api: any) {
  api.registerProvider("ompdeck-placeholder", {
    baseUrl: "http://127.0.0.1:9/v1",
    apiKey: "none",
    api: "openai-completions",
    models: [{
      id: "none",
      name: "OmpDeck placeholder",
      reasoning: false,
      input: ["text"],
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      contextWindow: 1_000_000,
      maxTokens: 4096,
    }],
  });
}
