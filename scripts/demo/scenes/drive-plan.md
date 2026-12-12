# Pricing page on the card layout

Move `src/pages/pricing.tsx` from the old table to the shared `Card` component, so the pricing page matches the rest of the site.

## Steps

1. Add a `price` slot and a `highlight` flag to `Card`.
2. Render the three plans as cards: Starter, Team and Enterprise.
3. Keep the comparison table below the cards, folded on mobile.
4. Update the pricing tests and the visual snapshot.

## Open questions

- Enterprise has no list price in the design file.
- The yearly toggle moves above the cards.
