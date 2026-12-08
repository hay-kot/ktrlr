import { render } from "@solidjs/web";
import { App } from "./App";
import "./styles/tokens.css";
import "./styles/shell.css";
import "./styles/forms.css";
import "./styles/reader.css";
import "./comments/comments.css";
import "./fences/fences.css";
import "./search/search.css";
import "./tree/tree.css";
import "./drive/drive.css";

const root = document.getElementById("app");
if (!root) throw new Error("index.html has no #app element");
render(() => <App />, root);
