import { useState } from "react";
import { Sun, Moon } from "lucide-react";

const preference = "modelharbor.theme";
type Theme = "light" | "dark";

function apply(theme: Theme) {
  document.documentElement.dataset.theme = theme;
  document
    .querySelector('meta[name="theme-color"]')
    ?.setAttribute("content", theme === "dark" ? "#101827" : "#ffffff");
}

try {
  apply(localStorage.getItem(preference) === "dark" ? "dark" : "light");
} catch {
  apply("light");
}

export function ThemeSwitch() {
  const [theme, setTheme] = useState(document.documentElement.dataset.theme);
  function choose(next: Theme) {
    apply(next);
    setTheme(next);
    try {
      localStorage.setItem(preference, next);
    } catch {
      // The current tab can still switch themes when storage is unavailable.
    }
  }
  return (
    <section className="themeSwitch" aria-label="外观模式">
      <button
        type="button"
        aria-pressed={theme === "light"}
        onClick={() => choose("light")}
      >
        <Sun />
        浅色
      </button>
      <button
        type="button"
        aria-pressed={theme === "dark"}
        onClick={() => choose("dark")}
      >
        <Moon />
        深色
      </button>
    </section>
  );
}
