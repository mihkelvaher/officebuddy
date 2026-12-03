// Tauri doesn't have a Node.js server to do proper SSR
// so we use adapter-static with a fallback to index.html to put the site in SPA mode
// See: https://svelte.dev/docs/kit/single-page-apps
// See: https://v2.tauri.app/start/frontend/sveltekit/ for more info
export const ssr = false;

export async function load() {
  // `npm run dev` in a plain browser: install the in-memory mock backend before anything calls invoke().
  // import.meta.env.DEV is statically false in production builds, so the mock is tree-shaken out.
  if (import.meta.env.DEV && !(window as { __TAURI_INTERNALS__?: { invoke?: unknown } }).__TAURI_INTERNALS__?.invoke) {
    await import("$lib/devmock");
  }
  return {};
}
