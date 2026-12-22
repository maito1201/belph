import React from "react";
import ReactDOM from "react-dom/client";
import { client } from "./api";
import FullApp from "./full/FullApp";
import MiniApp from "./mini/MiniApp";
import "./styles/tokens.css";

const mode = client.windowMode();
document.body.classList.add(mode === "mini" ? "mode-mini" : "mode-full");

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>{mode === "mini" ? <MiniApp client={client} /> : <FullApp client={client} />}</React.StrictMode>,
);
