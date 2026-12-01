/** @type {import('tailwindcss').Config} */
export default {
  content: ["./index.html", "./src/**/*.{ts,tsx}"],
  darkMode: "class",
  theme: {
    extend: {
      fontFamily: {
        sans: ["Inter", "Segoe UI", "Ubuntu", "Cantarell", "Noto Sans", "system-ui", "sans-serif"],
        mono: ["JetBrains Mono", "Cascadia Code", "Fira Code", "ui-monospace", "monospace"],
      },
      colors: {
        accent: {
          50: "#eef6ff",
          100: "#d9eaff",
          200: "#bcdaff",
          300: "#8ec3ff",
          400: "#59a1ff",
          500: "#337dfc",
          600: "#1d5ef1",
          700: "#1649dd",
          800: "#193db3",
          900: "#1a388d",
        },
      },
      boxShadow: {
        pop: "0 10px 30px -10px rgba(0,0,0,.35), 0 2px 6px -2px rgba(0,0,0,.2)",
      },
    },
  },
  plugins: [],
};
