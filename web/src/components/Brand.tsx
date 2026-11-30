/** Kurva's mark and name: the desktop's top bar, and a phone's chart toolbar in its place. */
export function Brand() {
  return (
    <div class="brand">
      <img src="/kurva-logo.jpg" width="24" height="24" alt="Kurva" />
      <span class="brand-name" aria-hidden="true">
        <b>Kurva</b>
      </span>
    </div>
  );
}
