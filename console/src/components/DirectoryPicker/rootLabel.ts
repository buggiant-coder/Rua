const ROOT_LABEL_KEYS: Record<string, string> = {
  Home: "projects.homeDirectory",
  Desktop: "projects.desktopDirectory",
  Documents: "projects.documentsDirectory",
  Downloads: "projects.downloadsDirectory",
  "Shared storage": "projects.phoneStorage",
};

/**
 * Platform directory roots arrive with stable English keys from the server.
 * Map them to the user's language; unknown names (SD cards, custom roots) pass
 * through unchanged.
 */
export function directoryRootLabel(
  name: string,
  t: (key: string) => string,
): string {
  const key = ROOT_LABEL_KEYS[name];
  return key ? t(key) : name;
}
