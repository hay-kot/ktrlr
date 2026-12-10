// Repo path -> site path, relative to site/docs. sync.mts copies each repo
// file to its site path. coverage.mts reads the same map, so a checkout that
// never ran the sync still finds these pages.
export const syncedPages: Record<string, string> = {
  "README.md": "docs/index.md",
  "docs/commands.md": "docs/commands.md",
  "docs/mods.md": "docs/mods.md",
  "docs/labels.md": "docs/labels.md",
  "docs/security.md": "docs/security.md",
  "docs/cloud-deploy.md": "docs/cloud-deploy.md",
  "docs/fences-demo.md": "docs/fences-demo.md",
  "docs/ktrl-protocol.md": "docs/ktrl-protocol.md",
  "defaults/AGENTS.md": "docs/guide.md",
  "UPSTREAM.md": "docs/upstream.md",
  "CONTRIBUTING.md": "docs/contributing.md",
  "CHANGELOG.md": "docs/releases.md",
};
