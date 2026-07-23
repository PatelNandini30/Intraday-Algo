// Terminal masthead: brand mark + light/dark toggle.
import React from "react";
import { Sun, Moon } from "lucide-react";

export default function Header({ light, setLight }) {
  return (
    <div className="hdr">
      <span className="brand"><span className="dot" /> Intraday <b>Algo</b></span>
      <span className="sub">1-minute backtester · optimizer · intraday / BTST / positional</span>
      <div className="right">
        <button className="icon-btn" onClick={() => setLight((v) => !v)}>
          {light ? <Moon size={14} /> : <Sun size={14} />}{light ? "Dark" : "Light"}
        </button>
      </div>
    </div>
  );
}
