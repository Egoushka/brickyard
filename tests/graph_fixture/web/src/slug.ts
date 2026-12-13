export function slugify(t: string): string {
  return clean(t).replace(/ /g, "-");
}

function clean(t: string): string {
  return t.trim();
}
