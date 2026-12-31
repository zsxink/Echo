import { startDesktopApp } from "./app/startDesktopApp";
// Explicit visual cascade: generated prototype declarations first, then the
// data-heavy effects panel, cover-derived variables, live-state supplements and
// compatibility for the production immersive host's current DOM structure.
import "./styles/tokens.css";
import "./styles/selection.css";
import "./styles/shell.css";
import "./styles/library.css";
import "./styles/player.css";
import "./styles/responsive.css";
import "./styles/effects.css";
import "./styles/artwork.css";
import "./styles/app-extras.css";
import "./styles/live-host.css";

const root = document.getElementById("root");
if (!root) {
  throw new Error("Echo: #root element is missing from index.html");
}

void startDesktopApp(root);
