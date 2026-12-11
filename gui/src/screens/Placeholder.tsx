// A screen that a later ticket fills in.
export function placeholder(title: string, what: string) {
  function PlaceholderScreen() {
    return (
      <section>
        <h2>{title}</h2>
        <div className="card muted">{what} Not built yet.</div>
      </section>
    );
  }
  PlaceholderScreen.displayName = `Placeholder(${title})`;
  return PlaceholderScreen;
}
