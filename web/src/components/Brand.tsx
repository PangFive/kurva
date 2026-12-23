/** Muara's mark and name: the desktop's top bar, and a phone's chart toolbar in its place. */
export function Brand() {
  return (
    <div class="brand">
      <img src="/muara-logo.png?v=6" width="24" height="24" alt="Muara" />
      <span class="brand-name" aria-hidden="true">
        <b>Muara</b>
      </span>
    </div>
  );
}
