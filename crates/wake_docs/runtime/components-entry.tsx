import "@@wake/docs/runtime/workbench-base.css";
import "@@wake/docs/runtime/components.css";
import { mount } from "@crab-dev/aot-dom";
import { App } from "@@wake/docs/runtime/app.tsx";
import { ComponentsApp } from "@@wake/docs/runtime/components.tsx";

const root = document.getElementById("root");
if (!root) throw new Error("Wake docs requires a #root element");
const isDemoFrame = new URLSearchParams(window.location.search).has("__wake_demo");
const Surface = isDemoFrame ? App : ComponentsApp;
mount(root, <Surface />);
