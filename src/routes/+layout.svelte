<script lang="ts">
  import "../app.css";
  import { onMount } from "svelte";
  import { installNavigationGuard } from "$lib/util/links";
  let { children } = $props();

  // The webview must never navigate away from the app (links in rendered content are handled explicitly).
  onMount(() => installNavigationGuard());
</script>

{@render children()}
