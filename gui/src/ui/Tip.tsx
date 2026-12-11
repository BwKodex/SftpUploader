// A help tooltip: hover or focus the marker.
export function Tip({ text }: { text: string }) {
  return (
    <span className="tip" tabIndex={0} aria-label={text} role="note">
      ⓘ<span className="tipbox" aria-hidden="true">{text}</span>
    </span>
  );
}
