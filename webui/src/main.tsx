import "@unocss/reset/tailwind.css";
import "virtual:uno.css";
import "./styles.css";
import { render } from "solid-js/web";
import { App } from "./App";

const root = document.getElementById("root");
if (root) {
  render(() => <App />, root);
}
