"use strict";
// The server's page. Texts from the server only ever become text, never HTML.

const $ = (id) => document.getElementById(id);
const KEEP = "fennecpace-token";
/** Kept for this tab, or for the whole browser if it is to be remembered. */
let token = sessionStorage.getItem(KEEP) ?? localStorage.getItem(KEEP);
let me = null;
/** What new passwords need. */
let rules = null;
/** The open page, also after a reload. */
const OPEN = "fennecpace-open";
let tab = sessionStorage.getItem(OPEN);

const WHY = {
  "wrong-credentials": "Wrong name or password.",
  "second-factor": "Wrong code. Wait for the next one and try again.",
  "signed-out": "You are signed out.",
  "code-expired": "This code is wrong, already used or too old.",
  "name-taken": "This name is taken.",
  "not-allowed": "Not allowed.",
  "locked": "This account is locked.",
  "too-many-tries": "Too many wrong tries. Wait a little: every further one makes the wait longer, up to 15 minutes.",
  "backup-unreadable": "The backup does not open: wrong passphrase, or a damaged file.",
  "internal": "The server failed. Its log says why.",
};
const NAME_RULE = "Name: up to 32 letters, digits, dots, - and _. Password: everything on the list.";
const LAST_ADMIN = "Not possible: nobody else could manage the server then.";

class Refused extends Error {
  constructor(code, texts) {
    super((texts && texts[code]) || WHY[code] || "The server did not accept this.");
    this.code = code;
  }
}

async function send(path, body, texts) {
  const file = body instanceof Blob;
  let answer;
  try {
    answer = await fetch("/v1" + path, {
      method: "POST",
      headers: {
        "Content-Type": file ? "application/octet-stream" : "application/json",
        ...(token && { Authorization: "Bearer " + token }),
      },
      body: file ? body : JSON.stringify(body ?? {}),
    });
  } catch {
    throw new Refused("", { "": "The server does not answer." });
  }
  if (answer.ok) return answer;
  const code = (await answer.json().catch(() => ({}))).error;
  // Not the server's own answer but that of a proxy in front of it.
  if (!code) throw new Refused("", { "": "The server is not reachable right now, or just starting. Try again in a minute." });
  if (code === "signed-out" && token) {
    signedOut();
    show(signInPage(WHY[code]));
  }
  throw new Refused(code, texts);
}
const ask = async (path, body, texts) => (await send(path, body, texts)).json();

/** An element: `h("p", {class: "small"}, "text", other)`. */
function h(tag, props = {}, ...inside) {
  const made = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) {
    if (name.startsWith("on")) made.addEventListener(name.slice(2), value);
    else if (typeof value === "boolean") made[name] = value;
    else made.setAttribute(name, value);
  }
  made.append(...inside.flat().filter((x) => x !== null && x !== undefined && x !== false));
  return made;
}

/** A button that is off while its work runs, and says what went wrong. */
function button(text, work, kind = "") {
  return h("button", {
    type: "button", class: kind,
    onclick: async (event) => {
      const at = event.currentTarget;
      at.disabled = true;
      try { await work(); } catch (error) { toast(error.message); } finally { at.disabled = false; }
    },
  }, text);
}

/** What an input must hold: `input => what is wrong, or null`. */
const checks = new WeakMap();
/** Where a refusal belongs, if the form has that field. */
const FIELD_OF = {
  "code-expired": "invite", "name-taken": "username", "second-factor": "code",
  "wrong-credentials": "password", recovery: "recovery", "backup-unreadable": "passphrase",
};

function complain(input, text) {
  const line = $(input.id + "-error");
  line.textContent = text;
  input.setAttribute("aria-invalid", String(text !== ""));
}

const wrongIn = (input) => {
  if (input.required && !(input.type === "checkbox" ? input.checked : input.value)) {
    return input.type === "checkbox" ? "Tick this first." : "This is missing.";
  }
  const own = checks.get(input)?.(input);
  if (own) return own;
  return input.validity.valid ? null : input.validationMessage;
};

/** A form: `work` gets the values by name. What is wrong stands under its field, and nothing
 *  typed is lost. */
function form(fields, action, work, kind = "main") {
  const error = h("p", { class: "note red", role: "alert", hidden: true });
  const go = h("button", { class: kind }, action);
  const made = h("form", {
    novalidate: "",
    onsubmit: async (event) => {
      event.preventDefault();
      const inputs = [...made.querySelectorAll("input[id]")];
      error.hidden = true;
      inputs.forEach((input) => complain(input, wrongIn(input) || ""));
      const bad = inputs.find((input) => input.getAttribute("aria-invalid") === "true");
      if (bad) { bad.focus(); return; }
      const values = Object.fromEntries(new FormData(made));
      go.disabled = true;
      go.textContent = "One moment…";
      try {
        await work(values, made);
      } catch (e) {
        const at = made.elements[FIELD_OF[e.code]];
        if (at?.id) {
          complain(at, e.message);
          at.focus();
          at.select();
        } else {
          error.textContent = e.message;
          error.hidden = false;
        }
      } finally {
        go.disabled = false;
        go.textContent = action;
      }
    },
  }, fields, error, h("div", { class: "row end" }, go));
  return made;
}

let ids = 0;
/** An input with its label above, and below it a hint and what is wrong. `check` as in
 *  `checks`; `extra` stands in the input's right end. */
function field(text, name, { check, hint, extra, ...props } = {}) {
  const id = `f${ids += 1}`;
  const input = h("input", {
    id, name, required: true, "aria-describedby": `${id}-error ${id}-hint`, ...props,
    oninput: () => complain(input, ""),
  });
  if (check) checks.set(input, check);
  const checkbox = props.type === "checkbox";
  const label = h("label", { for: id, class: checkbox ? "check" : "" }, checkbox && input, text);
  return h("div", { class: "field" }, label,
    !checkbox && h("div", { class: "box" }, input, extra?.(input)),
    hint && h("p", { class: "small", id: `${id}-hint` }, hint),
    h("p", { class: "error", id: `${id}-error`, role: "alert" }));
}

// What a new password needs. The server decides, by the same rules: `crates/sync/src/password.rs`.
const ROWS = ["abcdefghijklmnopqrstuvwxyz", "01234567890", "qwertyuiop", "qwertzuiop", "asdfghjkl",
  "zxcvbnm", "yxcvbnm", "1qay2wsx3edc"];
const WORDS = ["password", "passwort", "kennwort", "letmein", "welcome", "willkommen", "iloveyou",
  "changeme", "geheim", "admin", "fennecpace", "treadmill"];

function easy(text, name) {
  const low = [...text.toLowerCase()].slice(0, 201);
  const all = low.join("");
  const plain = low.map((c) => ({ "@": "a", $: "s", 0: "o", 3: "e" })[c] ?? c).join("").replace(/[^\p{L}\p{N}]/gu, "");
  const inRow = low.some((_, i) => {
    const part = low.slice(i, i + 4);
    return part.length === 4 && ROWS.some((row) => row.includes(part.join("")) || row.includes(part.toReversed().join("")));
  });
  return /(.)\1{3}|(.{2,})\2\2|^(.+)\3$/su.test(all) || inRow || WORDS.some((word) => plain.includes(word))
    || (name.length >= 3 && all.includes(name.toLowerCase()));
}

/** What the server asks for: `[what, whether a password has it]`. */
const needs = () => [
  [`${rules.length} characters or more`, (text) => [...text].length >= rules.length],
  rules.cases && ["Upper- and lower-case letters", (text) => /\p{Lu}/u.test(text) && /\p{Ll}/u.test(text)],
  rules.digit && ["A number", (text) => /[0-9]/.test(text)],
  rules.symbol && ["A symbol or a space", (text) => /[^\p{L}\p{N}]/u.test(text)],
  rules.hard_to_guess && [HARD, (text, name) => text !== "" && !easy(text, name)],
].filter(Boolean);
const HARD = "Hard to guess: no common word, no name, nothing like 1234 or asdasd";

/** A password that can be shown; warns of Caps Lock. A `fresh` one ticks off while typing what
 *  it needs; the second one says whether it is the same as the first, called `same`. */
function password(text, name, fresh = false, same = null) {
  const caps = h("p", { class: "small warn", hidden: true }, "Caps Lock is on.");
  const list = needs();
  const state = same ? h("p", { class: "small" }) : h("ul", { class: "needs" }, list.map(([need]) => h("li", {}, need)));
  const first = (input) => input.form.elements[same].value;
  const owner = (input) => input.form?.elements.username?.value ?? me?.username ?? "";
  const lacks = (input) => list.filter(([, met]) => !met(input.value, owner(input)));
  const say = (input) => {
    if (same) {
      const good = input.value !== "" && input.value === first(input);
      state.className = good ? "small good" : "small";
      state.textContent = good ? "✓ The same" : input.value ? "Not the same yet" : "";
      return;
    }
    const open = lacks(input);
    list.forEach((need, i) => {
      const met = !open.includes(need);
      state.children[i].className = met ? "good" : "";
      state.children[i].setAttribute("aria-label", `${need[0]}: ${met ? "yes" : "not yet"}`);
    });
  };
  const made = field(text, name, {
    type: "password", autocomplete: fresh ? "new-password" : "current-password",
    check: fresh && ((input) => {
      if (same) return input.value === first(input) ? null : "The two passwords differ.";
      if ([...input.value].length > 200) return "At most 200 characters.";
      return lacks(input).length ? "It needs everything on the list above." : null;
    }),
    extra: (input) => {
      const eye = h("button", {
        type: "button", class: "eye", "aria-label": `Show: ${text}`,
        onclick: () => {
          const shown = input.type === "password";
          input.type = shown ? "text" : "password";
          eye.textContent = shown ? "Hide" : "Show";
          input.focus();
        },
      }, "Show");
      return eye;
    },
  });
  const input = made.querySelector("input");
  for (const kind of ["keydown", "keyup"]) {
    input.addEventListener(kind, (event) => { caps.hidden = !event.getModifierState?.("CapsLock"); });
  }
  input.addEventListener("blur", () => { caps.hidden = true; });
  made.append(caps);
  if (fresh) {
    made.insertBefore(state, made.querySelector(".error"));
    // Follows the whole form: the name, or the first password, may be changed last.
    queueMicrotask(() => {
      say(input);
      input.form?.addEventListener("input", () => say(input));
      input.form?.addEventListener("reset", () => queueMicrotask(() => say(input)));
    });
  }
  return made;
}

const userName = (fresh) => field("Name", "username", {
  autocomplete: "username", autocapitalize: "none", spellcheck: "false",
  ...(fresh && {
    hint: "Letters, digits, dots, - and _",
    check: ({ value }) => /^[A-Za-z0-9._-]{1,32}$/.test(value) ? null
      : value.length > 32 ? "At most 32 characters." : "Only letters without accents, digits, dots, - and _.",
  }),
});
const digits = (text, name) => field(text, name, {
  inputmode: "numeric", autocomplete: "one-time-code", maxlength: "7",
  check: ({ value }) => /^\d{6}$/.test(value.replace(/ /g, "")) ? null : "Six digits are needed.",
});

let hide;
function toast(text) {
  $("toast").textContent = text;
  $("toast").classList.add("on");
  clearTimeout(hide);
  hide = setTimeout(() => $("toast").classList.remove("on"), 4000);
}

/** Opens a dialog; `make` gets the function that closes it. */
function dialog(title, make, closable = true) {
  const box = h("dialog", { "aria-label": title });
  const close = () => { box.close(); box.remove(); };
  box.append(h("div", {}, h("h2", {}, title), make(close),
    closable && h("div", { class: "row end" }, button("Close", close))));
  box.addEventListener("cancel", (event) => { event.preventDefault(); if (closable) close(); });
  document.body.append(box);
  box.showModal();
}

function confirmed(title, text, action, work, typed) {
  dialog(title, (close) => h("div", { class: "list" }, h("p", { class: "soft" }, text),
    form(typed ? [field(`Type “${typed}” to confirm`, "typed", {
      autocomplete: "off", check: ({ value }) => value === typed ? null : `Type exactly “${typed}”.`,
    })] : [], action, async () => {
      await work();
      close();
    }, "danger")));
}

/** Says "Copied" on itself: a toast would stand behind the dialog. */
function copy(text, title = "Copy") {
  const at = button(title, async () => {
    await navigator.clipboard.writeText(text);
    at.style.minWidth = `${at.offsetWidth}px`;
    at.textContent = "Copied";
    setTimeout(() => { at.textContent = title; }, 2000);
  });
  return at;
}

/** What is synced: "3 workouts · 12 runs · 27 settings". Only for one's own account. */
const synced = () => ["workout", "run", "setting"].map((kind) => {
  const n = me.records[kind] ?? 0;
  return `${n} ${kind}${n === 1 ? "" : "s"}`;
}).join(" · ");

async function qr(shown) {
  const { text, side, path } = await ask("/web/picture", shown,
    { "bad-request": "Devices need an https:// address: set FENNECPACE_ADDRESS on the server." });
  return { text, picture: drawing(side, path, { class: "qr", role: "img", "aria-label": "QR code", "shape-rendering": "crispEdges" }) };
}
function drawing(side, path, attributes) {
  const make = (name, given) => {
    const made = document.createElementNS("http://www.w3.org/2000/svg", name);
    for (const [key, value] of Object.entries(given)) made.setAttribute(key, value);
    return made;
  };
  const picture = make("svg", { viewBox: `0 0 ${side} ${side}`, ...attributes });
  picture.append(make("path", { d: path }));
  return picture;
}
/** The same globe as in the app. */
const globe = () => drawing(24, "M3 12 A9 9 0 1 0 21 12 A9 9 0 1 0 3 12 M3 12 H21 M12 3 A13 13 0 0 1 12 21 A13 13 0 0 1 12 3",
  { class: "globe", "aria-hidden": "true" });
const logo = () => h("img", { src: "/icon.svg", alt: "", width: 26, height: 19 });

/** How times are shown: `date`, `clock` and `zone`, kept in the account, so that every browser shows the
 *  same. What is not chosen follows the browser. The server itself knows only UTC. */
const look = { date: "", clock: "24", zone: "" };
/** Every order in use, each with a language that writes it so. */
const DATES = { dots: "de-CH", slashes: "en-GB", american: "en-US", iso: "sv-SE" };
const twelve = () => look.clock === "12";
const format = (ms, language, parts, zone = look.zone) =>
  new Date(ms).toLocaleString(language, { ...(zone && { timeZone: zone }), ...parts });
const date = (ms, language) => format(ms, language, { year: "numeric", month: "2-digit", day: "2-digit" });
/** The signed-in account, and with it how it wants times. */
async function readMe() {
  me = await ask("/web/me");
  look.zone = me.look.zone;
  // A zone this browser is too old for.
  try { date(0, []); } catch { look.zone = ""; }
  look.clock = me.look.clock || "24";
  look.date = me.look.date || (Object.keys(DATES).find((kind) => date(Date.now(), DATES[kind]) === date(Date.now(), [])) ?? "iso");
}
const clock = (ms, zone) => format(ms, twelve() ? "en-US" : "en-GB",
  { hour: "2-digit", minute: "2-digit", hourCycle: twelve() ? "h12" : "h23" }, zone);
const time = (ms) => `${date(ms, DATES[look.date])}, ${clock(ms)}`;
/** Minutes the chosen zone is ahead of UTC now, within a day. */
function ahead() {
  const now = new Date();
  const [hour, minute] = format(now, "en-GB", { hour: "2-digit", minute: "2-digit", hourCycle: "h23" }).split(":").map(Number);
  return (hour * 60 + minute - now.getUTCHours() * 60 - now.getUTCMinutes() + 1440) % 1440;
}
/** Sends only what was chosen: the rest may have changed in another browser. */
async function setLook(name, value) {
  try { await ask("/web/look", { [name]: value }); toast("Saved"); } catch (error) { toast(error.message); }
  await open(tab);
}
const two = (n) => String(n).padStart(2, "0");

// Controls of a settings row, as in the app: what is chosen applies at once.

/** Saves a moment after the last press. */
let later;
function soon(work) {
  clearTimeout(later);
  later = setTimeout(async () => {
    try { await work(); toast("Saved"); } catch (error) { toast(error.message); await open(tab); }
  }, 500);
}
function stepper(label, value, min, max, unit, set) {
  const shown = h("output", {});
  const less = h("button", { type: "button", "aria-label": `${label}: less`, onclick: () => go(-1) }, "−");
  const more = h("button", { type: "button", "aria-label": `${label}: more`, onclick: () => go(1) }, "+");
  const say = () => {
    shown.textContent = `${value} ${unit}${value === 1 ? "" : "s"}`;
    less.disabled = value <= min;
    more.disabled = value >= max;
  };
  function go(by) {
    value = Math.min(max, Math.max(min, value + by));
    say();
    set(value);
  }
  say();
  return h("div", { class: "stepper", role: "group", "aria-label": label }, less, shown, more);
}
const toggle = (label, on, set) => h("input", {
  type: "checkbox", role: "switch", class: "switch", "aria-label": label, checked: on,
  onchange: (event) => set(event.currentTarget.checked),
});
const segmented = (label, options, chosen, set) => h("div", { class: "segmented", role: "group", "aria-label": label },
  Object.entries(options).map(([value, text]) => h("button", {
    type: "button", "aria-pressed": String(value === chosen), onclick: () => set(value),
  }, text)));
const choice = (label, options, chosen, set) => h("select", {
  "aria-label": label, onchange: (event) => set(event.currentTarget.value),
}, Object.entries(options).map(([value, text]) => h("option", { value, selected: value === chosen }, text)));
/** For searching: without accents and capitals. */
const plain = (text) => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
const wordsOf = (query) => plain(query).split(/[\s/,]+/).filter(Boolean);
/** A search field and the list of buttons under it. `say` fills the list; Enter takes the first, the arrows walk. */
function finder(label, placeholder, say) {
  const list = h("div", { class: "found" });
  const search = h("input", { type: "search", "aria-label": label, placeholder, autocomplete: "off", spellcheck: "false", oninput: say });
  const keys = (event) => {
    const by = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (event.key === "Enter" && event.currentTarget === search) list.querySelector("button")?.click();
    if (!by) return;
    event.preventDefault();
    const stops = [search, ...list.querySelectorAll("button")];
    stops[stops.indexOf(document.activeElement) + by]?.focus();
  };
  search.addEventListener("keydown", keys);
  list.addEventListener("keydown", keys);
  return { search, list };
}
/** The time zones of a country, by its name: "switzerland" finds Europe/Zurich. Empty in browsers that cannot tell. */
function countriesOfZones() {
  const found = {};
  if (!Intl.Locale.prototype.getTimeZones) return found;
  const names = new Intl.DisplayNames("en", { type: "region", fallback: "none" });
  const letters = [..."ABCDEFGHIJKLMNOPQRSTUVWXYZ"];
  for (const code of letters.flatMap((a) => letters.map((b) => a + b))) {
    const name = names.of(code);
    if (name) for (const zone of new Intl.Locale("und", { region: code }).getTimeZones() ?? []) found[zone] ??= name;
  }
  return found;
}
const zoneName = (zone) => zone ? zone.replaceAll("_", " ")
  : `This device: ${Intl.DateTimeFormat().resolvedOptions().timeZone.replaceAll("_", " ")}`;
const SHOWN = 30;
/** Hundreds of zones are searched, not scrolled. */
function zoneDialog() {
  const countries = countriesOfZones();
  const zones = ["UTC", ...Intl.supportedValuesOf("timeZone").filter((zone) => zone !== "UTC")]
    .map((zone) => ({ zone, text: plain(`${zoneName(zone)} ${countries[zone] ?? ""}`) }));
  dialog("Time zone", (close) => {
    const more = h("p", { class: "small", role: "status" });
    const row = (zone) => h("button", {
      type: "button", "aria-pressed": String(zone === look.zone), onclick: () => { close(); setLook("zone", zone); },
    }, h("span", {}, zoneName(zone), countries[zone] && h("span", { class: "small" }, ` ${countries[zone]}`)),
    h("span", { class: "small" }, clock(Date.now(), zone)));
    const { search, list } = finder("Search time zones",
      Object.keys(countries).length ? "City or country" : "City, for example Zurich", () => say());
    function say() {
      const words = wordsOf(search.value);
      const hits = words.length ? zones.filter(({ text }) => words.every((word) => text.includes(word))).map(({ zone }) => zone)
        : [...new Set(["", look.zone, "UTC"])];
      list.replaceChildren(...hits.slice(0, SHOWN).map(row));
      list.scrollTop = 0;
      more.textContent = !words.length ? "Type to search all time zones." : !hits.length ? "Nothing found. Try the nearest large city."
        : hits.length > SHOWN ? `${hits.length - SHOWN} more: type on to narrow it down.` : "";
    }
    say();
    return h("div", { class: "list" }, search, list, more);
  });
}
/** One setting: its name and what it does on the left, its control on the right. */
const setting = (name, text, ...control) => h("div", { class: "item" },
  h("div", {}, h("div", { class: "name" }, name), h("p", { class: "small" }, text)),
  h("div", { class: "control" }, control));
const settings = (title, ...rows) => h("div", { class: "card settings" }, title && h("h2", {}, title), rows);

/** A time of day, `value` as "03:00". The browser's own field would follow the browser's language. */
function timeOfDay(label, value, set) {
  const at = h("input", {
    "aria-label": label, value, ...(twelve() ? { type: "time" } : { inputmode: "numeric", maxlength: "5" }),
    onchange: () => {
      if (/^([01]?\d|2[0-3]):[0-5]\d$/.test(at.value)) { set(at.value); return; }
      toast("A time from 00:00 to 23:59.");
      at.value = value;
    },
  });
  return at;
}
function size(bytes) {
  const units = ["B", "kB", "MB", "GB"];
  let at = 0;
  while (bytes >= 1000 && at < 3) { bytes /= 1000; at += 1; }
  return `${at && bytes < 10 ? bytes.toFixed(1) : Math.round(bytes)} ${units[at]}`;
}
const madeAt = (name) => {
  const [, y, m, d, hh, mm, ss] = name.match(/(\d{4})(\d\d)(\d\d)-(\d\d)(\d\d)(\d\d)/).map(Number);
  return Date.UTC(y, m - 1, d, hh, mm, ss);
};
const item = (name, tags, line, actions) => h("div", { class: "item" },
  h("div", {}, h("div", { class: "name" }, name, tags), h("p", { class: "small" }, line)),
  h("div", { class: "row" }, actions));
/** Pictures are drawn, not linked: the page allows no picture from anywhere but its own files. */
const SIDE = 160;
function square(picture) {
  const at = h("canvas", { width: SIDE, height: SIDE, "aria-hidden": "true" });
  const pen = at.getContext("2d");
  const side = Math.min(picture.width, picture.height);
  pen.fillStyle = "#12171d";
  pen.fillRect(0, 0, SIDE, SIDE);
  pen.drawImage(picture, (picture.width - side) / 2, (picture.height - side) / 2, side, side, 0, 0, SIDE, SIDE);
  return at;
}
/** The round picture of an account, or the first letter of its name until there is one. */
function face({ name, picture }) {
  const at = h("span", { class: "face", "aria-hidden": "true" }, [...name][0].toUpperCase());
  if (picture) {
    createImageBitmap(new Blob([Uint8Array.from(atob(picture), (c) => c.charCodeAt(0))]))
      .then((made) => at.replaceChildren(square(made)), () => {});
  }
  return at;
}
/** Lets the user choose a picture. Only a small square of it leaves the browser, without place or camera. */
function choosePicture() {
  const file = h("input", { type: "file", accept: "image/*", onchange: async () => {
    try {
      const made = await createImageBitmap(file.files[0]).catch(() => { throw new Error("This picture cannot be read. Try a JPEG or PNG file."); });
      const small = await new Promise((done) => square(made).toBlob(done, "image/jpeg", 0.85));
      await send("/web/own-picture", small);
      await open("My account");
      toast("Picture changed");
    } catch (error) { toast(error.message); }
  } });
  file.click();
}
async function removePicture() {
  await send("/web/own-picture", new Blob([]));
  await open("My account");
}
const tag = (text, kind = "") => h("span", { class: "tag " + kind }, text);

// Signing in.

/** A browser does not tell the name of its computer. The one the user gave is kept for the next sign-in. */
const NAMED = "fennecpace-browser";
/** Made once: signed in again, this browser takes its old place in the list of devices. */
const INSTALL = "fennecpace-install";
function install() {
  let own = localStorage.getItem(INSTALL);
  if (!own) {
    own = [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");
    localStorage.setItem(INSTALL, own);
  }
  return own;
}
const browser = () => {
  const agent = navigator.userAgent;
  const first = (names) => names.find(([sign]) => agent.includes(sign))?.[1];
  const program = first([["Firefox", "Firefox"], ["Edg", "Edge"], ["Chrome", "Chrome"], ["Safari", "Safari"]]) ?? "Browser";
  const system = first([["Android", "Android"], ["iPhone", "iPhone"], ["iPad", "iPad"], ["Windows", "Windows"], ["Mac OS", "Mac"], ["Linux", "Linux"]]);
  return { name: localStorage.getItem(NAMED) || (system ? `${program} on ${system}` : program), platform: "web", install: install() };
};

/** Ticked, the server keeps the browser signed in for 30 days after its last use, else for 12 hours. */
const remember = () => field("Keep me signed in", "keep", {
  type: "checkbox", required: false, checked: true, hint: "For 30 days after the last use. Not on a computer others use.",
});

async function signedIn(session, keep) {
  token = session.token;
  sessionStorage.setItem(KEEP, token);
  if (!keep) return;
  await ask("/web/keep");
  localStorage.setItem(KEEP, token);
  sessionStorage.removeItem(KEEP);
}
function signedOut() {
  // Another tab may have signed in again since.
  if (localStorage.getItem(KEEP) === token) localStorage.removeItem(KEEP);
  token = me = tab = null;
  everything.close();
  sessionStorage.removeItem(KEEP);
  sessionStorage.removeItem(OPEN);
  document.querySelectorAll("dialog").forEach((d) => d.remove());
}

async function signOut() {
  const { list } = await devices();
  await ask("/devices/remove", { id: list.find((d) => d.this).id });
  signedOut();
  await begin();
}
/** The round button with the first letter of the name, and the menu it opens. */
function ownMenu() {
  const go = (work) => async () => { turn(false); await work(); };
  const menu = h("div", { class: "menu", id: "own-menu", hidden: true },
    h("p", {}, h("strong", {}, me.username), h("span", { class: "small" }, me.admin ? "Admin" : "Signed in")),
    button("Sign out", go(signOut)));
  const at = h("button", {
    type: "button", class: "avatar", "aria-label": `Account: ${me.username}`, "aria-expanded": "false", "aria-controls": "own-menu",
    onclick: () => turn(menu.hidden),
  }, face({ name: me.username, picture: me.picture }));
  function turn(on) {
    menu.hidden = !on;
    at.setAttribute("aria-expanded", String(on));
  }
  $("who").onkeydown = (event) => { if (event.key === "Escape" && !menu.hidden) { turn(false); at.focus(); } };
  shutMenu = () => turn(false);
  return [at, menu];
}
let shutMenu = () => {};
for (const kind of ["pointerdown", "focusin"]) {
  document.addEventListener(kind, (event) => { if (!$("who").contains(event.target)) shutMenu(); });
}

function show(...content) {
  $("main").className = me ? "" : "narrow";
  $("search").hidden = !me;
  $("tabs").replaceChildren(...(me ? pages().map(([name, page]) => h("button", {
    type: "button", ...(name === tab && { "aria-current": "page" }),
    onclick: () => open(name).catch((e) => toast(e.message)),
  }, name, name === "Server" && h("span", { class: "wide" }, " settings"))) : []));
  $("who").replaceChildren(...(me ? ownMenu() : []));
  $("main").replaceChildren(...content);
  if (!me) $("main").querySelector("input")?.focus();
}

const gate = (title, text, ...inside) =>
  h("div", { class: "card" }, h("h1", {}, title), text && h("p", { class: "soft" }, text), ...inside);
const to = (text, page) => button(text, () => show(page()), "link");

function signInPage(note) {
  let entered = null;
  const fields = [
    userName(), password("Password", "password"), remember(),
  ];
  return gate("Sign in", note, form(fields, "Sign in", async ({ keep, ...values }) => {
    try {
      await signedIn(await ask("/sign-in", { ...values, device: browser() }), keep);
    } catch (error) {
      if (error.code !== "second-factor") throw error;
      entered = values;
      show(gate("Two-step sign-in", "Enter the six digits from your authenticator app.",
        form([digits("Code", "code")], "Sign in", async ({ code }) => {
          await signedIn(await ask("/sign-in", { ...entered, code: code.replace(/ /g, ""), device: browser() }), keep);
          await begin();
        }), to("Back", signInPage)));
      return;
    }
    await begin();
  }), h("div", { class: "row" }, to("I have an invite", () => registerPage(false)), to("Forgot password", recoverPage)));
}

function registerPage(first) {
  return gate(first ? "Set up this server" : "New account",
    first ? "The first account manages the server. The set-up code is in the server's log." : null,
    form([
      field(first ? "Set-up code" : "Invite code", "invite", { autocomplete: "off", spellcheck: "false" }),
      userName(true),
      password("Password", "password", true), password("Password again", "again", true, "password"),
      h("p", { class: "small" }, "Your data is encrypted with the password: nobody can reset it for you."),
      remember(),
    ], "Create account", async ({ again, keep, ...values }) => {
      const made = await ask("/register", { ...values, device: browser() }, { "not-allowed": NAME_RULE });
      await signedIn(made, keep);
      recoveryDialog(made.recovery);
      await begin();
    }), !first && to("Back", signInPage));
}

function recoverPage() {
  return gate("Forgot password", "Your recovery code sets a new password.", form([
    userName(),
    field("Recovery code", "recovery", { autocomplete: "off", spellcheck: "false" }),
    password("New password", "password", true), remember(),
  ], "Set password", async ({ keep, ...values }) => {
    const made = await ask("/recover", { ...values, device: browser() },
      { "not-allowed": NAME_RULE, "wrong-credentials": "Wrong name or recovery code." }).catch((error) => {
      if (error.code === "wrong-credentials") error.code = "recovery";
      throw error;
    });
    await signedIn(made, keep);
    recoveryDialog(made.recovery);
    await begin();
  }), to("Back", signInPage));
}

function recoveryDialog(code) {
  dialog("Your recovery code", (close) => h("div", { class: "list" },
    form([
      h("p", { class: "soft" }, "The only way back in if you forget your password. Shown once: keep it in a password manager."),
      h("div", { class: "code" }, code.match(/.{1,5}/g).join("-")),
      h("div", { class: "row" }, copy(code)),
      field("I saved it", "saved", { type: "checkbox" }),
    ], "Continue", close)), false);
}

// Accounts.

async function accountsPage() {
  const { accounts } = await ask("/admin/status");
  const change = (body) => async () => {
    await ask("/admin/account", body, { "not-allowed": LAST_ADMIN });
    await open("Accounts");
  };
  const fact = (name, value, kind = "") => h("div", {}, h("dt", {}, name), h("dd", { class: kind }, String(value)));
  const card = (a) => {
    const own = a.name === me.username;
    return h("section", { class: "card account", "aria-label": a.name },
      h("div", { class: "who" }, face(a), h("div", {},
        h("h2", { class: "name" }, a.name, own && tag("You", "lime"), a.admin && tag("Admin"), a.locked && tag("Locked", "red")),
        h("p", { class: "small" }, a.seen_ms ? `Last seen ${time(a.seen_ms)}` : "Never seen"))),
      h("dl", {},
        fact("Devices", a.devices), fact("Storage", size(a.bytes)),
        fact("Two-step sign-in", a.second_factor ? "On" : "Off", a.second_factor ? "good" : "weak")),
      h("div", { class: "row" }, own ? button("Manage my account", () => open("My account")) : [
        button(a.admin ? "Remove admin" : "Make admin", change({ id: a.id, admin: !a.admin })),
        button(a.locked ? "Unlock" : "Lock", change({ id: a.id, locked: !a.locked })),
        button("Delete", () => confirmed(`Delete ${a.name}?`,
          "Workouts, runs and settings of this account are removed from the server. Its devices keep what they have.",
          "Delete account", async () => {
            await ask("/admin/account/delete", { id: a.id }, { "not-allowed": LAST_ADMIN });
            await open("Accounts");
          }, a.name), "danger"),
      ]));
  };
  const first = (a) => a.name === me.username ? 0 : 1;
  return [h("div", { class: "head" }, h("h1", {}, "Accounts"), button("Invite someone", invite, "main")),
    h("div", { class: "accounts" }, accounts.sort((a, b) => first(a) - first(b)).map(card)),
    h("p", { class: "small" }, "Every account is encrypted with its own key: you see names, sizes and times, never the content. "
      + "A new admin has to switch on two-step sign-in.")];
}

async function invite() {
  const code = await ask("/admin/invite");
  const { text, picture } = await qr({ invite: { code, address: location.origin } });
  dialog("Invite someone", () => h("div", { class: "card" }, picture,
    h("p", { class: "soft" }, "Scan it in FennecPace, or enter the code on this page. For one account, valid for 7 days."),
    h("div", { class: "code" }, code.match(/.{1,4}/g).join("-")),
    h("div", { class: "row" }, copy(code, "Copy code"), copy(text, "Copy link"))));
}

// Backups.

async function backupsPage() {
  const s = await ask("/admin/status");
  const last = s.backups[0];
  const now = button("Back up now", async () => {
    await ask("/admin/backup/new");
    toast("Backup made and read back");
    await open("Backups");
  }, "main");
  now.disabled = !s.backups_on;
  const at = (s.schedule.minute + ahead()) % 1440;
  const { minute, keep } = s.schedule;
  const plan = { minute, keep: { ...keep } };
  const save = () => soon(() => ask("/admin/backup/schedule", plan));
  const kept = (name, most, least = 0) => stepper(`${name}s kept`, keep[`${name}s`], least, most, name, (n) => {
    plan.keep[`${name}s`] = n;
    save();
  });
  return [h("div", { class: "head" }, h("h1", {}, "Backups"), now),
    !s.backups_on && h("p", { class: "note red" }, "No backups are made: the server has no backup passphrase (FENNECPACE_BACKUP_PASSPHRASE_FILE)."),
    s.failure && h("p", { class: "note red" }, `The last backup failed (${time(s.failure.at_ms)}): ${s.failure.why}`),
    h("div", { class: "card" },
      h("h2", {}, last ? `Last backup: ${time(madeAt(last.name))}` : "No backup yet"),
      h("div", { class: "list" }, s.backups.map((b) => item(time(madeAt(b.name)), [], size(b.bytes), [
        button("Check", async () => { await ask("/admin/backup/check", { name: b.name }); toast("The backup is whole and opens"); }),
        button("Download", () => download(b.name)),
        button("Restore", () => restoring(time(madeAt(b.name)), { name: b.name }), "danger"),
        button("Delete", () => confirmed(`Delete the backup of ${time(madeAt(b.name))}?`,
          s.backups.length === 1 ? "It is the only one. This cannot be undone." : "This cannot be undone.",
          "Delete backup", async () => {
            await ask("/admin/backup/delete", { name: b.name });
            toast("Backup deleted");
            await open("Backups");
          }), "danger"),
      ])))),
    s.backups_on && settings("Backup passphrase",
      setting("Needed on another server", "Every backup is locked with it, and a download does not contain it. "
        + "Keep it in your password manager. On this server it is used by itself.", button("Show", passphraseShown))),
    settings("Schedule",
      setting("Every day at", "When the backup is made.", timeOfDay("Every day at",
        `${two(Math.floor(at / 60))}:${two(at % 60)}`, (value) => {
          const [hour, minutes] = value.split(":").map(Number);
          plan.minute = (hour * 60 + minutes - ahead() + 1440) % 1440;
          save();
        })),
      setting("Daily backups", "How many days are kept.", kept("day", 90, 1)),
      setting("Weekly backups", "One for each week, after the days.", kept("week", 52)),
      setting("Monthly backups", "One for each month, after the weeks.", kept("month", 120))),
    h("div", { class: "card" }, h("h2", {}, "Restore from a file"),
      h("p", { class: "soft" }, "A backup you downloaded, from this server or another one."),
      form([
        field("Backup file", "file", { type: "file", accept: ".fpbackup" }),
      ], "Upload and check", async ({ file }) => {
        await send("/admin/backup/upload", file);
        try {
          await ask("/admin/backup/check", {});
        } catch (error) {
          if (error.code !== "backup-unreadable") throw error;
          passphraseDialog(file.name);
          return;
        }
        restoring(file.name, {});
      }, ""))];
}

async function passphraseShown() {
  const phrase = await ask("/admin/backup/passphrase");
  dialog("Backup passphrase", () => h("div", { class: "card" },
    h("p", { class: "soft" }, "Without it nobody can open the backups, not even you. Do not keep it beside them."),
    h("div", { class: "code long" }, phrase), h("div", { class: "row" }, copy(phrase))));
}

/** The uploaded backup does not open with this server's passphrase. */
function passphraseDialog(what) {
  dialog("Passphrase of this backup", (close) => h("div", { class: "list" },
    h("p", { class: "soft" }, "It does not open with this server's passphrase. If it comes from another server, "
      + "enter the backup passphrase of that one. If it does not work either, the file is damaged."),
    form([password("Backup passphrase", "passphrase")], "Open", async ({ passphrase }) => {
      await ask("/admin/backup/check", { passphrase });
      close();
      restoring(what, { passphrase });
    })));
}

async function download(name) {
  const answer = await send("/admin/backup/download", { name });
  saveAs(await answer.blob(), name);
}

function saveAs(content, name) {
  const link = h("a", { href: URL.createObjectURL(content), download: name });
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 60000);
}

function restoring(what, which) {
  confirmed("Restore this backup?",
    `All accounts go back to ${what}. Devices then bring what they have newer. The present data is kept on the server as *.before-restore.`,
    "Restore", async () => {
      const { restart } = await ask("/admin/backup/restore", which);
      toast(restart ? "Restored. Restart the server now." : "Restored");
      await begin();
    }, "restore");
}

// The server.

const rule = (name, text, key) => setting(name, text, toggle(name, rules[key], (on) => setRule(key, on)));
function setRule(key, value) {
  rules = { ...rules, [key]: value };
  soon(() => ask("/admin/password-rules", rules));
}

const LEVELS = ["info", "warn", "error"];
/** Entries on the page; the file has all. */
const LAST = 10;
/** The log: the newest first, and a file of all of it, the lines as the container prints them. */
async function logCard(version) {
  let entries = await ask("/admin/log");
  let least = 0;
  const list = h("div", { class: "log", role: "log", "aria-label": "Log" });
  const count = h("p", { class: "small", role: "status" });
  const line = ({ at_ms, level, text, times }) => h("div", { class: level },
    h("time", {}, time(at_ms)), h("span", { class: "level" }, level.toUpperCase()), h("span", {}, times > 1 ? `${text} (${times} times)` : text));
  const draw = () => {
    const shown = entries.filter(({ level }) => LEVELS.indexOf(level) >= least).reverse();
    count.textContent = shown.length > LAST ? `The last ${LAST} of ${shown.length}. Export has everything.` : "";
    list.replaceChildren(...(shown.length ? shown.slice(0, LAST).map(line) : [h("p", { class: "small" }, "Nothing here.")]));
  };
  const save = async () => {
    const lines = (await ask("/admin/log")).map(({ at_ms, level, text, times }) =>
      ({ time: new Date(at_ms).toISOString(), level, msg: text, ...(times > 1 && { times }) }));
    lines.unshift({ time: new Date().toISOString(), level: "info", msg: `Exported from FennecPace server ${version}` });
    saveAs(new Blob(lines.map((line) => `${JSON.stringify(line)}\n`), { type: "application/x-ndjson" }), `fennecpace-server-${new Date().toISOString().slice(0, 10)}.log`);
  };
  draw();
  return h("div", { class: "card" }, h("div", { class: "head" }, h("h2", {}, "Log"), h("div", { class: "row" },
    choice("Show", { info: "Everything", warn: "Warnings and errors", error: "Errors" }, "info", (value) => { least = LEVELS.indexOf(value); draw(); }),
    button("Refresh", async () => { entries = await ask("/admin/log"); draw(); }), button("Export", save))),
  h("p", { class: "small" }, "Sign-ins, changes of accounts, backups and errors. Names of accounts are in it, never their data, passwords or codes."),
  list, count);
}

async function serverPage() {
  const s = await ask("/admin/status");
  const facts = {
    Version: `v${s.version}`, Address: s.address || location.origin, "Running since": time(s.started_ms),
    Accounts: s.accounts.length, Database: size(s.bytes),
    Backups: `${s.backups.length}, ${size(s.backups.reduce((sum, b) => sum + b.bytes, 0))}`,
  };
  return [h("h1", {}, "Server settings"), h("div", { class: "card" },
    h("dl", {}, Object.entries(facts).flatMap(([name, value]) => [h("dt", {}, name), h("dd", {}, String(value))]))),
  settings("Sign-in",
    setting("Require two-step sign-in", "Every account has to set it up on this page. Until then its devices do not sync.",
      toggle("Require two-step sign-in", me.second_factor_required, (on) => {
        me.second_factor_required = on;
        soon(async () => {
          await ask("/admin/require-second-factor", { on });
          if (on && !me.second_factor) await open(tab);
        });
      }))),
  settings("Password rules",
    h("p", { class: "soft" }, "For new accounts and changed passwords. Passwords in use stay as they are."),
    setting("Shortest password", "Fewer characters are refused.",
      stepper("Shortest password", rules.length, 8, 64, "character", (n) => setRule("length", n))),
    rule("Upper and lower case", "At least one letter of each.", "cases"),
    rule("Number", "At least one digit.", "digit"),
    rule("Symbol", "At least one symbol or space.", "symbol"),
    rule("Hard to guess", "No common word, no account name, nothing like 1234 or asdasd.", "hard_to_guess")), await logCard(s.version)];
}

// One's own account.

async function devices() {
  return { list: await ask("/devices") };
}

async function ownPage() {
  const { list } = await devices();
  const again = () => open("My account");
  return [h("div", { class: "head" }, h("h1", {}, "My account"), button("Add a device", addDevice, "main")),
    ...[["Apps", logo, list.filter((d) => d.platform !== "web")], ["Browsers", globe, list.filter((d) => d.platform === "web")]].filter(([, , some]) => some.length).map(([title, icon, some]) =>
      h("div", { class: "card" }, h("h2", { class: "with-icon" }, icon(), title), h("div", { class: "list" }, some.map((d) =>
        item(d.name, [d.this && tag("This one", "lime")], `Last seen ${time(d.last_seen_ms)}`, button("Edit", () => editDevice(d, again))))))),
    settings("Account",
      setting("Synced", "What is on the server.", h("span", { class: "value" }, synced())),
      setting("Profile picture", "Whoever manages the server sees it beside your name.", h("div", { class: "row" },
        me.picture && button("Remove", removePicture), button(me.picture ? "Change" : "Upload", async () => choosePicture()))),
      setting("Two-step sign-in", me.second_factor ? "On. The password also needs a code from your authenticator app."
        : `Off. A code from an authenticator app protects you if someone learns your password.${me.admin ? " Recommended, as you manage this server." : ""}`,
      me.second_factor ? me.second_factor_required ? h("span", { class: "value" }, "Required by this server") : button("Switch off", secondFactorOff) : button("Set up", secondFactorOn, "main")),
      setting("Password", "Your devices stay signed in when you change it.", button("Change", passwordDialog)),
      setting("Recovery code", "The only way back in if you forget your password.",
        button("Make a new one", () => confirmed("New recovery code?", "The old one no longer works.", "Make a new one",
          async () => recoveryDialog(await ask("/recovery/new"))))),
      setting("Delete account", "Removes your data from this server. Your devices keep what they have.",
        button("Delete", () => confirmed("Delete your account?", "This cannot be undone.", "Delete account", async () => {
          await ask("/account/delete", {}, { "not-allowed": LAST_ADMIN });
          signedOut();
          await begin();
        }, me.username), "danger"))),
    settings("Date and time",
      h("p", { class: "soft" }, `Kept in your account, for every browser. It is now ${time(Date.now())}`),
      setting("Date format", "Day, month and year.", choice("Date format", Object.fromEntries(Object.entries(DATES).map(
        ([kind, language]) => [kind, date(Date.now(), language)])), look.date, (to) => setLook("date", to))),
      setting("Clock", "24 hours, or AM and PM.",
        segmented("Clock", { 24: "24 hours", 12: "AM / PM" }, look.clock, (to) => setLook("clock", to))),
      setting("Time zone", "The server itself keeps UTC.", h("button", {
        type: "button", class: "pick", "aria-label": `Time zone: ${zoneName(look.zone)}`, onclick: zoneDialog,
      }, zoneName(look.zone))))];
}

function editDevice(d, again) {
  dialog("Edit device", (close) => h("div", { class: "list" },
    form([field("Name", "name", { value: d.name, maxlength: 60, autocomplete: "off" })], "Save", async ({ name }) => {
      await ask("/devices/rename", { id: d.id, name });
      if (d.this) localStorage.setItem(NAMED, name.trim());
      close();
      await again();
    }),
    !d.this && button("Remove device", () => {
      close();
      confirmed(`Remove ${d.name}?`, "It no longer syncs. What is on it stays there.", "Remove", async () => {
        await ask("/devices/remove", { id: d.id });
        await again();
      });
    }, "danger")));
}

function passwordDialog() {
  dialog("Change password", (close) => form([
    password("New password", "password", true), password("New password again", "again", true, "password"),
  ], "Change password", async ({ password: value }) => {
    await ask("/password", { password: value }, { "not-allowed": NAME_RULE });
    close();
    toast("Password changed");
  }));
}

async function addDevice() {
  const { code, seconds } = await ask("/pairing/new");
  const { text, picture } = await qr({ device: { code, address: location.origin } });
  dialog("Add a device", () => h("div", { class: "card" }, picture,
    h("p", { class: "soft" }, `Scan it in FennecPace on the other device, or enter the code or the link there. For one device, valid for ${seconds / 60} minutes.`),
    h("div", { class: "code" }, code.match(/.{1,4}/g).join("-")),
    h("div", { class: "row" }, copy(code, "Copy code"), copy(text, "Copy link"))));
}

async function secondFactorOn() {
  const { link, secret } = await ask("/second-factor/new");
  const { picture } = await qr({ text: link });
  dialog("Two-step sign-in", (close) => h("div", { class: "card" }, picture,
    h("p", { class: "soft" }, "Scan it with your authenticator app, or type this secret there. Then enter the six digits it shows."),
    h("div", { class: "code long" }, secret), h("div", { class: "row" }, copy(secret)),
    form([digits("Code", "code")], "Switch on", async ({ code }) => {
      await ask("/second-factor/confirm", { code: code.replace(/ /g, "") });
      close();
      toast("Two-step sign-in is on");
      await begin();
    })));
}

function secondFactorOff() {
  dialog("Switch two-step sign-in off?", (close) => form([digits("Code from your authenticator app", "code")], "Switch off", async ({ code }) => {
    await ask("/second-factor/off", { code: code.replace(/ /g, "") });
    close();
    await begin();
  }, "danger"));
}

// What is shown.

const protect = async () => [h("h1", {}, tab === "Server" ? "Server settings" : tab), h("div", { class: "card" },
  h("h2", {}, "First protect your account"),
  h("p", { class: "soft" },
    "This server asks every account for two-step sign-in. Your devices sync once it is on. You need an authenticator app on your phone."),
  h("div", { class: "row" }, button("Set it up", secondFactorOn, "main")))];

function pages() {
  const all = [["My account", ownPage],
    ...(me.admin ? [["Accounts", accountsPage], ["Server", serverPage], ["Backups", backupsPage]] : [])];
  return me.second_factor_required && !me.second_factor ? all.map(([name]) => [name, protect]) : all;
}

/** Shows a page, or the first one if the account has no such page. */
async function open(name) {
  tab = name;
  await readMe();
  if (tab !== name) return;
  const [found, page] = pages().find(([n]) => n === name) ?? pages()[0];
  tab = name = found;
  sessionStorage.setItem(OPEN, name);
  const content = await page();
  if (tab === name) show(...content.filter(Boolean));
}

// Searching the whole page.

/** Other words people use, by the title they belong to. */
const ALSO = {
  "Two-step sign-in": "2fa mfa otp totp second factor security", "Date format": "region locale country language",
  "Time zone": "utc region", Clock: "time format 12h 24h", "Every day at": "backup time schedule hour",
  "Restore from a file": "upload import recover", "Invite someone": "new add account user", "Add a device": "qr code pair phone link",
  "Back up now": "create new", Log: "logs export errors history events viewer", "Profile picture": "avatar photo image upload", "Password": "change", Synced: "sync workouts runs settings", "Recovery code": "forgot password",
};
/** What a page offers, read off the page itself, so that nothing has to be listed twice. */
function offers(name, page) {
  const found = [];
  const add = (at, title, detail) => {
    const texts = [at, ...at.querySelectorAll("*")].flatMap((e) => [...e.childNodes].filter((n) => n.nodeType === 3).map((n) => n.data));
    const all = plain([name, title, ...texts, ALSO[title] ?? ""].join(" "));
    found.push({ name, title, detail, at, all: `${all} ${plain(title).replaceAll(" ", "")}`, nth: found.filter((o) => o.title === title).length });
  };
  for (const at of page.querySelectorAll(".head > button, h2, .item, dt")) {
    if (at.matches(".item")) add(at, at.querySelector(".name").firstChild.textContent, at.querySelector(".small").textContent);
    else if (at.matches("dt")) add(at, at.textContent, at.nextSibling.textContent);
    else add(at, at.textContent, at.matches("h2") ? at.parentElement.querySelector(":scope > .soft")?.textContent ?? "" : "");
  }
  return found;
}
/** The search in the bar at the top. */
const everything = (() => {
  let index = null;
  const none = h("p", { class: "small", role: "status" });
  const { search, list } = finder("Search everything", "Search", () => say());
  const box = h("div", { class: "results", hidden: true }, list, none);
  function say() {
    const words = wordsOf(search.value);
    box.hidden = !words.length;
    if (box.hidden) return;
    const first = plain(search.value.trim());
    const rank = ({ title }) => plain(title) === first ? -1 : plain(title).startsWith(first) ? 0 : words.every((word) => plain(title).includes(word)) ? 1 : 2;
    const hits = (index ?? []).filter(({ all }) => words.every((word) => all.includes(word))).sort((a, b) => rank(a) - rank(b));
    list.replaceChildren(...hits.map((hit) => h("button", { type: "button", onclick: () => go(hit).catch((e) => toast(e.message)) },
      h("span", {}, hit.title, hit.detail && h("span", { class: "small" }, hit.detail)), h("span", { class: "tag" }, hit.name))));
    list.scrollTop = 0;
    none.textContent = !index ? "Searching…" : hits.length ? "" : "Nothing found.";
  }
  async function load() {
    try {
      const all = await Promise.all(pages().map(async ([name, page]) => [
        { name, title: name, detail: "", all: plain(name), nth: 0 }, ...(page === protect ? [] : offers(name, h("div", {}, await page()))),
      ]));
      if (!me) return;
      index = all.flat();
      say();
    } catch (error) { toast(error.message); }
  }
  async function go({ name, title, nth, at }) {
    close();
    await open(name);
    if (!at) return;
    const there = offers(name, $("main")).filter((o) => o.title === title)[nth]?.at;
    if (!there) return;
    there.tabIndex = -1;
    there.focus({ preventScroll: true });
    there.scrollIntoView({ block: "center" });
    there.classList.add("spot");
    setTimeout(() => there.classList.remove("spot"), 2500);
  }
  function close() {
    search.value = "";
    index = null;
    list.replaceChildren();
    box.hidden = true;
  }
  $("search").append(search, box);
  search.addEventListener("focus", load);
  // Not on "blur": Safari gives a pressed button no focus, and the list would be gone before the press counts.
  for (const kind of ["pointerdown", "focusin"]) {
    document.addEventListener(kind, (event) => { if (!$("search").contains(event.target)) box.hidden = true; });
  }
  search.addEventListener("focus", say);
  document.addEventListener("keydown", (event) => {
    if (!me || document.querySelector("dialog")) return;
    if (event.key === "Escape" && $("search").contains(document.activeElement)) { close(); search.blur(); }
    if (event.key === "/" && !event.target.matches("input, select")) { event.preventDefault(); search.focus(); }
  });
  return { close };
})();

async function begin() {
  rules = await ask("/password-rules");
  if (!token) {
    const start = await ask("/web/start");
    show(start.new ? registerPage(true) : signInPage());
    return;
  }
  await open(tab);
}

begin().catch((error) => { if (!me && token === null && $("main").querySelector("form")) return; show(gate("FennecPace server", error.message)); });
