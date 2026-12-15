(function () {
  try {
    var saved = localStorage.getItem("dev_bridge_theme");
    var isDark =
      saved === "light" || saved === "dark"
        ? saved === "dark"
        : window.matchMedia
          ? window.matchMedia("(prefers-color-scheme: dark)").matches
          : true;
    var root = document.documentElement;
    root.classList.toggle("dark", isDark);
    root.dataset.theme = isDark ? "dark" : "light";
    root.style.colorScheme = isDark ? "dark" : "light";
  } catch (_) {}
})();
