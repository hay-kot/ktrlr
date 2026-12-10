// The landing page (overrides/home.html) is a standalone template, not the
// docs shell. Instant navigation would fetch it and swap its parts into the
// shell, so a link to it skips the theme's click handler and loads in full.
// Capture on document runs before the theme's listener on document.body.
document.addEventListener("click", event => {
  const link = event.target instanceof Element ? event.target.closest("a[href]") : null;
  const logo = document.querySelector("[data-md-component=logo]");
  if (!link || !logo) return;
  const target = new URL(link.href);
  if (target.origin === location.origin && target.pathname === new URL(logo.href).pathname) {
    event.stopPropagation();
  }
}, true);
