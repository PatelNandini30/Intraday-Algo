// dd/mm/yyyy date input with a calendar-picker icon. Displays and accepts
// dd/mm/yyyy (auto-inserting slashes and validating while you type), but stores
// ISO yyyy-mm-dd internally so the rest of the app / backend is unchanged. The
// calendar icon opens the native date picker.
import React, { useEffect, useRef, useState } from "react";
import { CalendarDays } from "lucide-react";

const isoToDisp = (iso) => {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso || "");
  return m ? `${m[3]}/${m[2]}/${m[1]}` : (iso || "");
};

// Strict dd/mm/yyyy -> ISO yyyy-mm-dd, or null if not a real calendar date.
const dispToIso = (disp) => {
  const m = /^(\d{2})\/(\d{2})\/(\d{4})$/.exec(disp);
  if (!m) return null;
  const [, dd, mm, yyyy] = m;
  const d = new Date(+yyyy, +mm - 1, +dd);
  if (d.getFullYear() === +yyyy && d.getMonth() === +mm - 1 && d.getDate() === +dd) {
    return `${yyyy}-${mm}-${dd}`;
  }
  return null;
};

export default function DateField({ value, onChange, width = 122 }) {
  const [txt, setTxt] = useState(isoToDisp(value));
  const hidden = useRef(null);
  // Keep the display in sync when the value changes elsewhere (picker, reset).
  useEffect(() => { setTxt(isoToDisp(value)); }, [value]);

  const onText = (e) => {
    const digits = e.target.value.replace(/\D/g, "").slice(0, 8);
    let out = digits;
    if (digits.length > 4) out = `${digits.slice(0, 2)}/${digits.slice(2, 4)}/${digits.slice(4)}`;
    else if (digits.length > 2) out = `${digits.slice(0, 2)}/${digits.slice(2)}`;
    setTxt(out);
    const iso = dispToIso(out);
    if (iso) onChange(iso); // commit only when it's a full, valid date
  };

  // On blur, snap back to the last valid canonical value (auto-correct).
  const onBlur = () => setTxt(isoToDisp(value));

  const openPicker = () => {
    const h = hidden.current;
    if (h && typeof h.showPicker === "function") h.showPicker();
    else h && h.focus();
  };

  return (
    <div style={{ position: "relative", display: "inline-flex", alignItems: "center" }}>
      <input
        value={txt}
        onChange={onText}
        onBlur={onBlur}
        placeholder="dd/mm/yyyy"
        inputMode="numeric"
        style={{ width, paddingRight: 24 }}
      />
      <button
        type="button"
        title="Pick date"
        onClick={openPicker}
        style={{ position: "absolute", right: 5, display: "flex", alignItems: "center", background: "none", border: "none", padding: 0, cursor: "pointer", color: "var(--gold)" }}
      >
        <CalendarDays size={15} />
      </button>
      <input
        ref={hidden}
        type="date"
        value={value || ""}
        onChange={(e) => onChange(e.target.value)}
        tabIndex={-1}
        aria-hidden="true"
        style={{ position: "absolute", right: 5, width: 1, height: 1, opacity: 0, pointerEvents: "none" }}
      />
    </div>
  );
}
