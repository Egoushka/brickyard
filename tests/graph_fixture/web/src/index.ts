import { slugify } from "./slug";

export function title(t: string): string {
  return slugify(t);
}

export function render(x: string): string {
  return x;
}
