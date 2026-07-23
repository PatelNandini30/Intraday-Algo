// Small formatting / parsing helpers shared across the app.
export const toMin = (hhmm) => { const [h, m] = hhmm.split(":").map(Number); return h * 60 + m; };
export const num = (v, d = 2) => (v == null || isNaN(v) ? "-" : Number(v).toFixed(d));
export const cls = (v) => (v >= 0 ? "pos" : "neg");
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
export const parseNums = (str) =>
  (str || "").split(",").map((x) => x.trim()).filter(Boolean).map(Number).filter((x) => !isNaN(x));
export const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

// Normalize a typed date to ISO YYYY-MM-DD (the only format the backend accepts).
// Accepts YYYY-MM-DD, YYYY/MM/DD, DD-MM-YYYY, DD/MM/YYYY and trims whitespace.
export const toIsoDate = (v) => {
  if (!v) return v;
  const t = String(v).trim();
  let m = t.match(/^(\d{4})[-/](\d{1,2})[-/](\d{1,2})$/); // year-first
  if (m) return `${m[1]}-${m[2].padStart(2, "0")}-${m[3].padStart(2, "0")}`;
  m = t.match(/^(\d{1,2})[-/](\d{1,2})[-/](\d{4})$/); // day-first
  if (m) return `${m[3]}-${m[2].padStart(2, "0")}-${m[1].padStart(2, "0")}`;
  return t; // leave as-is; backend will report if genuinely unparseable
};
