/** A few choices side by side, one of them picked. */
export function Choice<T extends string>({
  label,
  value,
  choices,
  onPick,
}: {
  label: string;
  value: T;
  choices: Array<{ value: T; label: string; icon?: string }>;
  onPick(value: T): void;
}) {
  return (
    <div className="views" role="group" aria-label={label}>
      {choices.map((c) => (
        <button
          key={c.value}
          aria-label={c.icon ? c.label : undefined}
          title={c.icon ? c.label : undefined}
          aria-pressed={value === c.value}
          onClick={() => onPick(c.value)}
        >
          {c.icon ? <span aria-hidden>{c.icon}</span> : c.label}
        </button>
      ))}
    </div>
  );
}
