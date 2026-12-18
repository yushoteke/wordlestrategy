const COLOR_CYCLE = ["grey", "green", "yellow"];
const ENUM_VALUE = { grey: 3, green: 1, yellow: 2 };
const INITIAL_GUESSES = ["tares", "tales", "rates", "lanes"];

let rows = [];
let focusedIdx = -1;
let busy = false;
let requestId = 0;
let fatalShown = false;

const rowsEl = document.getElementById("rows");
const choicesEl = document.getElementById("choices");
const statusEl = document.getElementById("status");
const nextBtn = document.getElementById("nextBtn");
const resetBtn = document.getElementById("resetBtn");

const worker = new Worker("./solver-worker.js");

function makeRow() {
  return {
    letters: ["", "", "", "", ""],
    colors: ["grey", "grey", "grey", "grey", "grey"],
    frozen: false,
  };
}

function setStatus(text, level = "error") {
  statusEl.textContent = text;
  statusEl.className = text ? level : "";
}

function render() {
  rowsEl.innerHTML = "";
  rows.forEach((row, ri) => {
    const rowEl = document.createElement("div");
    rowEl.className = "row" + (row.frozen ? " frozen" : "");

    row.letters.forEach((letter, ci) => {
      const box = document.createElement("div");
      const isFocused = ri === rows.length - 1 && ci === focusedIdx;
      box.className = "box " + row.colors[ci] + (isFocused ? " focused" : "");
      box.textContent = letter;
      box.addEventListener("click", () => onBoxClick(ri, ci));
      rowEl.appendChild(box);
    });

    rowsEl.appendChild(rowEl);
  });
}

function onBoxClick(ri, ci) {
  if (busy) return;
  if (ri !== rows.length - 1) return;
  const row = rows[ri];
  if (row.frozen) return;

  if (focusedIdx !== ci) {
    focusedIdx = ci;
  } else {
    const current = row.colors[ci];
    row.colors[ci] = COLOR_CYCLE[(COLOR_CYCLE.indexOf(current) + 1) % COLOR_CYCLE.length];
  }
  render();
}

window.addEventListener("keydown", (event) => {
  if (busy) return;
  const row = rows[rows.length - 1];
  if (!row || row.frozen || focusedIdx < 0) return;

  if (event.key === "Backspace") {
    event.preventDefault();
    row.letters[focusedIdx] = "";
    if (focusedIdx > 0) focusedIdx -= 1;
    render();
  } else if (event.key.length === 1 && /[a-zA-Z]/.test(event.key)) {
    event.preventDefault();
    row.letters[focusedIdx] = event.key.toLowerCase();
    if (focusedIdx < 4) focusedIdx += 1;
    render();
  }
});

function describeError(result) {
  return result.error || "The solver could not process that clue history.";
}

function onWorkerMessage(event) {
  const message = event.data;
  if (!message || typeof message !== "object") return;

  if (message.type === "fatal") {
    if (!fatalShown) {
      fatalShown = true;
      busy = false;
      nextBtn.disabled = false;
      setStatus("The local solver failed to load: " + message.error, "error");
    }
    return;
  }

  if (message.type !== "result") return;
  if (message.id !== requestId) return;

  busy = false;
  nextBtn.disabled = false;

  if (!message.ok) {
    renderChoices([]);
    setStatus(describeError(message), "error");
    return;
  }

  renderChoices(message.guesses || []);
  rows.forEach((row) => {
    row.frozen = true;
  });
  rows.push(makeRow());
  focusedIdx = -1;

  if (message.tier === 80) {
    setStatus(
      "No SCOWL 40 or 70 candidates matched these clues; using SCOWL 80.",
      "info",
    );
  } else if (message.tier === 70) {
    setStatus(
      "No SCOWL 40 candidates matched these clues; using SCOWL 70.",
      "info",
    );
  } else {
    setStatus("");
  }

  render();
}

function onWorkerError(event) {
  if (fatalShown) return;
  fatalShown = true;
  busy = false;
  nextBtn.disabled = false;
  setStatus("The local solver crashed: " + (event.message || "unknown error"), "error");
}

worker.addEventListener("message", onWorkerMessage);
worker.addEventListener("error", onWorkerError);

function onNext() {
  if (busy) return;
  const active = rows[rows.length - 1];
  if (!active) return;
  if (active.letters.some((letter) => letter === "")) {
    setStatus("Fill all 5 letters first.", "error");
    return;
  }

  busy = true;
  nextBtn.disabled = true;
  setStatus("Solving...", "loading");
  const myRequestId = ++requestId;

  const history = rows.map((row) => ({
    word: row.letters.join(""),
    colors: row.colors.map((color) => ENUM_VALUE[color]),
  }));

  worker.postMessage({
    type: "solve",
    id: myRequestId,
    history,
  });
}

function onReset() {
  requestId += 1;
  busy = false;
  nextBtn.disabled = false;
  rows = [makeRow()];
  focusedIdx = -1;
  renderChoices(INITIAL_GUESSES);
  setStatus("");
  render();
}

function renderChoices(words) {
  choicesEl.replaceChildren();
  words.slice(0, 5).forEach((word) => {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "choice";
    button.textContent = word.toUpperCase();
    button.addEventListener("click", () => onChoiceClick(word));
    choicesEl.appendChild(button);
  });
}

function onChoiceClick(word) {
  if (busy) return;
  const active = rows[rows.length - 1];
  if (!active || active.frozen) return;
  active.letters = word.split("");
  focusedIdx = -1;
  render();
}

nextBtn.addEventListener("click", onNext);
resetBtn.addEventListener("click", onReset);

onReset();
