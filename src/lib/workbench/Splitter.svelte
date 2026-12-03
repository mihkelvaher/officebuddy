<script lang="ts">
  // Vertical drag handle. Reports pixel deltas; the parent clamps and persists sizes.
  let { onDrag, onEnd, onDblClick }: { onDrag: (dx: number) => void; onEnd?: () => void; onDblClick?: () => void } = $props();
  let dragging = $state(false);

  function down(e: PointerEvent) {
    if (e.button !== 0) return;
    e.preventDefault();
    dragging = true;
    let last = e.clientX;
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => {
      const dx = ev.clientX - last;
      last = ev.clientX;
      if (dx) onDrag(dx);
    };
    const up = () => {
      dragging = false;
      el.removeEventListener("pointermove", move);
      el.removeEventListener("pointerup", up);
      el.removeEventListener("pointercancel", up);
      onEnd?.();
    };
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="splitter" class:dragging onpointerdown={down} ondblclick={onDblClick}></div>

<style>
  .splitter {
    flex: none;
    width: 5px;
    margin: 0 -2px;
    z-index: 5;
    cursor: col-resize;
    position: relative;
  }
  .splitter::after {
    content: "";
    position: absolute;
    top: 0;
    bottom: 0;
    left: 2px;
    width: 1px;
    background: var(--border);
    transition: background 0.15s;
  }
  .splitter:hover::after,
  .splitter.dragging::after {
    left: 1px;
    width: 3px;
    background: var(--accent);
  }
</style>
