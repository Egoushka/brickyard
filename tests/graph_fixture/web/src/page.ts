export function render(x: string): string {
  return x + "!";
}

export function show(view: { render(x: string): string }): string {
  return view.render("a");
}
