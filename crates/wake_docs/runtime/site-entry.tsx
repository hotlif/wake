import { mount } from "@crab-dev/aot-dom";
import { App } from "@@wake/docs/runtime/app.tsx";

const root = document.getElementById("root");
if (!root) throw new Error("Wake docs requires a #root element");
mount(root, <App />);
