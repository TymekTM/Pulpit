// Deckboard extension shims injected before package entry loads.
"use strict";
var __EXT_ROOT = __EXT_ROOT__, __EXT_PACKAGE = __EXT_PACKAGE__;
var __timer_seq = 0, __timers = {}, __new_intervals = [], __cleared_intervals = [];
var __keep_resident = false, __pending_set_values = [];
var __module_cache = {}, __module_stack = [], __ext_exports = null, __ext_instance = null;
var __err = (e) => (e && e.message || e) + (e && e.stack ? " @ " + e.stack : "");
var __fmt = (a) => Array.from(a, (x) => { try { return typeof x === "string" ? x : JSON.stringify(x); } catch (_) { return String(x); } }).join(" ");
var console = {};
[["log","info"],["info","info"],["warn","warn"],["error","error"],["debug","debug"]].forEach(([k,l]) => { console[k] = function () { __host_log(l, __fmt(arguments)); }; });
if (!String.prototype.substr) String.prototype.substr = function (s, l) { let n = this.length; if (s < 0) s = Math.max(0, n + s); return this.slice(s, s + Math.max(0, l === undefined ? n - s : l)); };
function __run_timer(id) { let t = __timers[id]; if (t && typeof t.cb === "function") try { t.cb(); } catch (e) { __host_log("error", __EXT_PACKAGE + " timer: " + __err(e)); } }
function __add_timer(cb, ms, once) { let id = ++__timer_seq; __timers[id] = { cb, ms }; __new_intervals.push({ id, ms, once }); return id; }
function setInterval(cb, ms) { return __add_timer(cb, ms, false); }
function clearInterval(id) { delete __timers[id]; __cleared_intervals.push(id); }
function setTimeout(cb, ms) { let id = __add_timer(() => { clearInterval(id); cb(); }, ms === undefined ? 0 : ms, true); return id; }
function clearTimeout(id) { clearInterval(id); }
function __flush_set_values() { let o = __pending_set_values; __pending_set_values = []; return o; }
var __cb = (fn) => (p, cb) => { try { cb(null, fn(p)); } catch (e) { cb(e); } };
var __unsupported = (pfx, name) => function () { let cb = arguments[arguments.length - 1], err = new Error(pfx + name + " is not supported by pulpit-ext"); if (typeof cb === "function") cb(err); else throw err; };
var __path = (() => {
    let sl = (p) => String(p).replace(/\\/g, "/");
    let join = (...a) => sl(a.map(String).filter((x) => x !== "").join("/")).replace(/\/{2,}/g, "/");
    let dirname = (p) => { p = sl(p); let i = p.lastIndexOf("/"); return i <= 0 ? "." : p.slice(0, i); };
    let basename = (p) => { p = sl(p); let i = p.lastIndexOf("/"); return i < 0 ? p : p.slice(i + 1); };
    let extname = (p) => { let b = basename(p), i = b.lastIndexOf("."); return i <= 0 ? "" : b.slice(i); };
    let resolve = (...a) => { let p = join(...a); return (/^[a-zA-Z]:/.test(p) || p[0] === "/") ? p : join(__EXT_ROOT, p); };
    let normalize = (p) => { let out = []; for (let s of sl(p).split("/")) { if (s === "." || s === "") continue; if (s === ".." && out.length && out[out.length - 1] !== "..") out.pop(); else out.push(s); } return out.join("/"); };
    return { join, dirname, basename, extname, resolve, normalize, sep: "/", delimiter: ";" };
})();
var __fs = {
    readFileSync: (p, enc) => { let d = __host_read_file(String(p)); if (d === null) throw new Error("ENOENT: no such file or directory, open '" + p + "'"); return enc === "base64" ? __host_read_file_base64(String(p)) : d; },
    existsSync: (p) => __host_file_exists(String(p)),
    readdirSync: (p) => { let l = __host_list_dir(String(p)); if (l === null) throw new Error("ENOENT: no such directory, open '" + p + "'"); return l; },
    writeFileSync: (p, d) => __host_write_file(String(p), String(d)),
    statSync: (p) => ({ isFile: () => __host_file_exists(String(p)), isDirectory: () => false }),
    createReadStream: __unsupported("fs.", "createReadStream"), openSync: __unsupported("fs.", "open"),
    closeSync: () => {}, close: (_, cb) => { if (typeof cb === "function") cb(null); },
    constants: {}, F_OK: 0, R_OK: 4, W_OK: 2, X_OK: 1, promises: {},
    accessSync: (p) => { if (!__host_file_exists(String(p))) throw new Error("EACCES: permission denied, access '" + p + "'"); },
    appendFileSync: (p, d) => { let s = String(p); __host_write_file(s, (__host_file_exists(s) ? __host_read_file(s) || "" : "") + String(d)); },
};
"access appendFile chmod chown copyFile fchmod fchown fdatasync fstat fsync ftruncate futimes lchown lchmod link lstat mkdir mkdtemp open readlink realpath rename rmdir symlink truncate unlink utimes writeFile".split(" ").forEach((n) => { __fs[n] = __unsupported("fs.", n); });
__fs.readFile = __cb(__fs.readFileSync); __fs.readdir = __cb(__fs.readdirSync); __fs.stat = __cb(__fs.statSync);
__fs.exists = (p, cb) => cb(__fs.existsSync(p));
var __fs_extra = {
    readJsonSync: (p) => JSON.parse(__fs.readFileSync(p)),
    writeJsonSync: (p, o) => __fs.writeFileSync(p, JSON.stringify(o, null, 2)),
    readFile: __fs.readFile, readJson: __cb((p) => __fs_extra.readJsonSync(p)),
    existsSync: __fs.existsSync, pathExistsSync: __fs.existsSync,
    writeFile: (p, d, cb) => { __fs.writeFileSync(p, d); if (cb) cb(null); },
};
var __os = {
    platform: () => "win32", arch: () => "x64", type: () => "Windows_NT", release: () => "10.0.0",
    hostname: __host_hostname, homedir: __host_home_dir, tmpdir: __host_tmp_dir,
    EOL: "\r\n", loadavg: () => [0, 0, 0], uptime: () => 0,
    cpus: () => {
        let t = __host_cpu_times(), n = Math.max(1, __host_cpu_count());
        let times = { user: Math.floor(t.user / n), nice: 0, sys: Math.max(0, Math.floor((t.kernel - t.idle) / n)), idle: Math.floor(t.idle / n), irq: 0 };
        return Array.from({ length: n }, () => ({ model: "CPU", speed: 0, times }));
    },
    totalmem: () => __host_mem_info().total, freemem: () => __host_mem_info().free,
};
function __EventEmitter() { if (!(this instanceof __EventEmitter)) return new __EventEmitter(); this._handlers = {}; }
Object.assign(__EventEmitter.prototype, {
    on(ev, cb) { (this._handlers[ev] = this._handlers[ev] || []).push(cb); return this; },
    once(ev, cb) { let w = (...a) => { this.off(ev, w); cb.apply(this, a); }; return this.on(ev, w); },
    off(ev, cb) { let l = this._handlers[ev] || [], i = l.indexOf(cb); if (i >= 0) l.splice(i, 1); return this; },
    emit(ev, ...a) { let l = (this._handlers[ev] || []).slice(); l.forEach((f) => f.apply(this, a)); return l.length > 0; },
});
__EventEmitter.prototype.removeListener = __EventEmitter.prototype.off;
__EventEmitter.EventEmitter = __EventEmitter.default = __EventEmitter.Event = __EventEmitter;
var __util = {
    _extend: (t, ...ss) => Object.assign(t, ...ss.map((s) => s || {})),
    deprecate: (fn) => function (...a) { return fn.apply(this, a); },
    format: (f, ...a) => {
        let u = 0, out = String(f).replace(/%[sdifjoO%]/g, (m) => {
            if (m === "%%") return "%";
            let v = a[u++]; if (v === undefined) return "";
            if (m === "%j") { try { return JSON.stringify(v); } catch (_) { return ""; } }
            return String(v);
        });
        return u < a.length ? out + " " + a.slice(u).map(String).join(" ") : out;
    },
    promisify: (fn) => (...a) => new Promise((res, rej) => fn(...a, (e, v) => (e ? rej(e) : res(v)))),
    inspect: (v) => { try { return JSON.stringify(v); } catch (_) { return String(v); } },
    inherits: (c, s) => { c.prototype = Object.create(s.prototype, { constructor: { value: c, enumerable: false } }); },
    callbackify: (fn) => (...a) => {
        let cb = a.pop();
        try { let r = fn(...a); if (r && typeof r.then === "function") r.then((v) => cb(null, v), cb); else cb(null, r); } catch (e) { cb(e); }
    },
};
var __child_process = {
    exec: (cmd, opts, cb) => {
        if (typeof opts === "function") cb = opts;
        let r = __host_shell_exec(String(cmd)), child = { killed: true, kill: () => {}, on: () => child, stdout: { on: () => {} }, stderr: { on: () => {} } };
        if (typeof cb === "function") cb(r.error ? new Error(r.error) : null, r.stdout || "", r.stderr || "");
        return child;
    },
    execSync: (cmd) => { let r = __host_shell_exec(String(cmd)); if (r.error) throw new Error(r.error); return r.stdout || ""; },
    execFile: (file, args, opts, cb) => { if (typeof opts === "function") cb = opts; return __child_process.exec(Array.isArray(args) ? file + " " + args.join(" ") : file, cb); },
    spawn: (file, args) => {
        __keep_resident = true;
        let full = file + " " + (Array.isArray(args) ? args.join(" ") : ""), h = {};
        let child = {
            killed: false, pid: 0, kill: () => { child.killed = true; return child; },
            on: (ev, cb) => { h[ev] = cb; return child; },
            stdout: { on: (ev, cb) => { h["out_" + ev] = cb; return child.stdout; } },
            stderr: { on: (ev, cb) => { h["err_" + ev] = cb; return child.stderr; } },
        };
        setTimeout(() => {
            if (child.killed) return;
            let res; try { res = JSON.parse(__host_spawn_capture(full)); } catch (e) { res = { error: String(e), code: -1 }; }
            [() => res.error && h.error && h.error(new Error(res.error)), () => res.stdout && h.out_data && h.out_data(res.stdout), () => res.stderr && h.err_data && h.err_data(res.stderr), () => h.close && h.close(res.code === undefined ? 0 : res.code)]
                .forEach((s) => { try { s(); } catch (e) { __host_log("debug", "spawn handler: " + __err(e)); } });
        }, 0);
        return child;
    },
};
function __fetch(url, opts = {}) {
    let spec = { url: String(url), method: opts.method || "GET", headers: opts.headers || {}, body: opts.body === undefined ? null : String(opts.body), timeout_ms: opts.timeout_ms || 15000 };
    return new Promise((resolve, reject) => {
        let r = __host_http(JSON.stringify(spec));
        if (r.error) return reject(new Error(r.error));
        let body = r.body == null ? "" : r.body;
        resolve({
            ok: r.status >= 200 && r.status < 300, status: r.status, statusText: "", url: String(url),
            headers: { get: () => null, raw: () => ({}) }, text: () => Promise.resolve(body),
            json: () => new Promise((ok, err) => { try { ok(JSON.parse(body)); } catch (e) { err(e); } }),
        });
    });
}
var __opn = (t) => Promise.resolve(__host_open(String(t)));
var __wintools = {
    shutdown: () => __host_shell_exec("shutdown /s /t 0"), restart: () => __host_shell_exec("shutdown /r /t 0"),
    logoff: () => __host_shell_exec("shutdown /l"), sleep: () => __host_shell_exec("rundll32.exe powrprof.dll,SetSuspendState 0,1,0"),
};
function __wmi_query(opts, cb) {
    let cmd = "wmic path " + opts.class;
    if (opts.where) { let w = opts.where; cmd += " where " + (typeof w === "string" ? w : Object.keys(w).map((k) => k + " like '%" + w[k] + "%'").join(" and ")); }
    let r = __host_shell_exec(cmd + " get /format:list"), rows = [], cur = {};
    if (!r.error) {
        for (let line of String(r.stdout || "").split(/\r?\n/)) {
            if (!line.trim()) { if (Object.keys(cur).length) rows.push(cur); cur = {}; continue; }
            let eq = line.indexOf("="); if (eq > 0) cur[line.slice(0, eq)] = line.slice(eq + 1);
        }
        if (Object.keys(cur).length) rows.push(cur);
    }
    if (typeof cb === "function") cb(r.error ? new Error(r.error) : null, rows);
    return rows;
}
__wmi_query.Query = __wmi_query;
var __process = {
    platform: "win32", arch: "x64", version: "v16.20.0", versions: { node: "16.20.0", v8: "9.4.146.24", uv: "1.43.0", openssl: "1.1.1" },
    env: {}, argv: [__EXT_PACKAGE], cwd: () => __EXT_ROOT,
    exit: (c) => __host_log("warn", __EXT_PACKAGE + " called process.exit(" + c + ") - ignored"),
    nextTick: (cb) => { __keep_resident = true; setTimeout(cb, 0); },
    hrtime: () => { let ms = Date.now(), a = [Math.floor(ms / 1000), (ms % 1000) * 1e6]; a.bigint = () => 0n; return a; },
};
var process = __process, global = typeof globalThis !== "undefined" ? globalThis : this;
var __Buffer = {
    from: (v) => ({ data: v, toString: () => (typeof v === "string" ? v : String(v)), length: v.length }),
    alloc: (n) => ({ data: new Uint8Array(n), length: n, toString: () => "" }), isBuffer: () => false,
};
var __INPUT_METHOD = { INPUT_TEXT: "input:text", INPUT_KEY: "input:key", INPUT_SELECT: "input:select", INPUT_FILE: "input:file", INPUT_FOLDER: "input:input-folder", INPUT_FOLDER2: "input:folder", INPUT_COLOR: "input:color", INPUT_CHECKBOX: "input:checkbox", INPUT_TEXTAREA: "input:multilinetext" };
var __PLATFORMS = { WINDOWS: "WINDOWS", MAC: "MAC", LINUX: "LINUX", SUN: "SUN", OPENBSD: "OPENBSD", ANDROID: "ANDROID", AIX: "AIX", windows: "WINDOWS", mac: "MAC", linux: "LINUX" };
function __Extension() { this.name = ""; this.inputs = []; this.configs = {}; this.platforms = ["WINDOWS"]; }
Object.defineProperty(__Extension.prototype, "selections", { get() { return [{ header: this.name }].concat(this.inputs); } });
__Extension.prototype.execute = () => {};
var __kit_log = {};
["info","warn","error","debug"].forEach((l) => { __kit_log[l] = function (...a) { __host_log(l, __EXT_PACKAGE + ": " + a.join(" ")); }; });
function __DeckboardExtension(n, inputs, exec) { this.name = n; this.inputs = inputs || []; this.execute = exec || (() => {}); this.configs = {}; this.platforms = ["WINDOWS"]; }
__DeckboardExtension.prototype = Object.create(__Extension.prototype); __DeckboardExtension.prototype.constructor = __DeckboardExtension;
var __kit = {
    Extension: __Extension, DeckboardExtension: __DeckboardExtension, extensionLog: (l, m) => __host_log(String(l || "info"), String(m)),
    INPUT_METHOD: __INPUT_METHOD, Platforms: __PLATFORMS, PLATFORMS: __PLATFORMS, ICONS: { FONTAWESOME_SOLID: "fas", FONTAWESOME_BRAND: "fab", ICONS: "ion" }, log: __kit_log,
    InputTypes: { text: "input:text", key: "input:key", select: "input:select", file: "input:file", folder: "input:folder", color: "input:color", checkbox: "input:checkbox", textarea: "input:multilinetext" },
};
var __electron = {
    dialog: { showErrorBox: (t, m) => __host_dialog_error(String(t), String(m)), showMessageBox: (o) => __host_dialog_error("Pulpit", JSON.stringify(o)), showOpenDialog: () => __host_log("warn", __EXT_PACKAGE + ": electron dialog.showOpenDialog not supported") },
    app: { getPath: () => __EXT_ROOT }, BrowserWindow: function () { this.webContents = { send: () => {} }; },
};
function __url_parse(s) { let m = /^(\w+:)\/\/([^\/:?#]+)(?::(\d+))?(\/[^?#]*)?(\?[^#]*)?(#.*)?$/.exec(s) || []; return { protocol: m[1] || "http:", hostname: m[2] || "", port: m[3] || "", path: (m[4] || "/") + (m[5] || ""), href: s }; }
var __emit = (evts, ev, args) => (evts[ev] || []).forEach((f) => { try { f.apply(null, args); } catch (e) { __host_log("error", "http event handler: " + e); } });
function __http_request(options, cb) {
    __keep_resident = true;
    let o = typeof options === "string" ? __url_parse(options) : options;
    let url = (o.protocol || "http:") + "//" + (o.hostname || o.host || "") + (o.port ? ":" + o.port : "") + (o.path || "/"), method = (o.method || "GET").toUpperCase(), body = null, events = {};
    let req = {
        setHeader: () => req, removeHeader: () => req, setTimeout: () => req, destroy: () => {},
        write: (c) => { body = (body === null ? "" : body) + c; return req; },
        on: (ev, f) => { (events[ev] = events[ev] || []).push(f); return req; }, once: (ev, f) => req.on(ev, f),
        end: (chunk) => {
            if (chunk !== undefined) req.write(chunk);
            setTimeout(() => {
                let r = __host_http(JSON.stringify({ url, method, body })), p;
                try { p = typeof r === "string" ? JSON.parse(r) : r; } catch (_) { p = { error: String(r) }; }
                if (p.error && p.status === 0) return __emit(events, "error", [new Error(p.error)]);
                let re = {}, resp = { statusCode: p.status || 0, headers: { "content-type": ["application/json"] }, setEncoding: () => resp, on: (ev, f) => { (re[ev] = re[ev] || []).push(f); return resp; } };
                if (typeof cb === "function") cb(resp);
                __emit(events, "response", [resp]);
                setTimeout(() => __emit(re, "data", [p.body === undefined ? "" : p.body]), 0);
                setTimeout(() => __emit(re, "end", []), 0);
            }, 0);
            return req;
        },
    };
    return req;
}
var __http_mod = { request: __http_request, ClientRequest: function () {}, get: (o, cb) => { o = typeof o === "string" ? __url_parse(o) : o; o.method = "GET"; return __http_request(o, cb); } };
var __debug_fn = Object.assign((ns) => Object.assign(function () { __host_log("debug", "[" + ns + "] " + __fmt(arguments)); }, { enabled: true, namespace: ns }), { enable: () => {}, disable: () => {}, namespaces: "", colors: [], log: console.error });
var __assert_mod = Object.assign((c, m) => { if (!c) throw new Error(m || "assertion failed"); }, {
    equal: (a, b, m) => { if (a != b) throw new Error(m || "assert.equal failed"); },
    strictEqual: (a, b, m) => { if (a !== b) throw new Error(m || "assert.strictEqual failed"); },
    fail: (m) => { throw new Error(m || "assert.fail"); },
});
__assert_mod.ok = __assert_mod;
function __xml_parse_node(str, pos, opts) {
    let gt = str.indexOf(">", pos); if (gt < 0) return [{}, str.length];
    let tag = /^<([\w:.-]+)/.exec(str.slice(pos - 1)), name = tag ? tag[1] : "?", sc = str[gt - 1] === "/";
    let attrs = {}, am, are = /([\w:.-]+)="([^"]*)"/g, as = str.slice(pos + name.length, sc ? gt - 1 : gt);
    while ((am = are.exec(as)) !== null) attrs[am[1]] = am[2];
    let children = [], text = "", p = (sc ? gt - 1 : gt) + 1;
    if (!sc) {
        let close_re = new RegExp("</" + name.replace(/[:.]/g, "\\.") + "\\s*>");
        while (p < str.length) {
            let lt = str.indexOf("<", p);
            if (lt < 0) { text += str.slice(p); p = str.length; break; }
            if (lt > p) text += str.slice(p, lt);
            if (str[lt + 1] === "/") { p = lt; break; }
            if (str.slice(lt, lt + 9) === "<![CDATA[") { let ce = str.indexOf("]]>", lt); text += str.slice(lt + 9, ce < 0 ? str.length : ce); p = (ce < 0 ? str.length : ce) + 3; continue; }
            let ch = __xml_parse_node(str, lt + 1, opts); if (ch[0] !== null) children.push(ch[0]); p = ch[1];
        }
        let cm = close_re.exec(str.slice(p)); p = cm ? p + cm.index + cm[0].length : str.length;
    }
    let obj = {}; if (Object.keys(attrs).length) obj.$ = attrs;
    for (let c of children) for (let k in c) {
        if (opts && opts.explicitArray === false) obj[k] = obj[k] === undefined ? c[k] : (Array.isArray(obj[k]) ? obj[k].concat([c[k]]) : [obj[k], c[k]]);
        else (obj[k] = Array.isArray(obj[k]) ? obj[k] : []).push(Array.isArray(c[k]) && c[k].length === 1 ? c[k][0] : c[k]);
    }
    if (!children.length && text.trim()) obj._ = text;
    return [{ [name]: obj }, p];
}
var __xml2js = {
    Parser: function (o) { this._opts = o || {}; },
    parseString: (xml, a, b) => {
        let opts = typeof a === "object" ? a : {}, cb = typeof a === "function" ? a : b;
        try {
            let parsed = {}, p = 0; xml = String(xml).replace(/<[?]([\s\S]*?)[?]>/g, "");
            while (p < xml.length) {
                let lt = xml.indexOf("<", p); if (lt < 0) break;
                if (xml[lt + 1] === "!") { p = xml.indexOf(">", lt) + 1; continue; }
                let [node, next] = __xml_parse_node(xml, lt + 1, opts); Object.assign(parsed, node); p = next;
            }
            if (typeof cb === "function") cb(null, parsed); return parsed;
        } catch (e) { if (typeof cb === "function") cb(e, null); }
    },
    parseStringPromise: (xml, opts) => new Promise((res, rej) => __xml2js.parseString(xml, opts || {}, (e, r) => (e ? rej(e) : res(r)))),
};
__xml2js.Parser.prototype.parseString = function (xml, cb) { __xml2js.parseString(xml, this._opts, cb); };
var __id = (x) => x, __id_cb = (b, cb) => { if (typeof cb === "function") cb(null, b); };
var __no_net = (m) => () => { throw new Error("net " + m + " are not available in this host"); };
var __builtin_modules = {
    "pulpit-kit": __kit, "pulpit-extension-kit": __kit, "child_process": __child_process, "node-fetch": __fetch,
    "electron": __electron, "fs": __fs, "fs-extra": __fs_extra, "graceful-fs": __fs, "path": __path, "os": __os,
    "util": __util, "events": __EventEmitter, "opn": __opn, "open": __opn, "wintools": __wintools, "win-tools": __wintools,
    "node-wmi": __wmi_query, "process": __process, "buffer": { Buffer: __Buffer, Buffer2: __Buffer },
    "zlib": { inflateSync: __id, gunzipSync: __id, deflateSync: __id, inflate: __id_cb, gunzip: __id_cb },
    "tty": { isatty: () => false, setRawMode: () => {} },
    "net": { connect: __no_net("sockets"), createConnection: __no_net("sockets"), createServer: __no_net("servers") },
    "xml2js": __xml2js, "debug": __debug_fn, "constants": {}, "assert": __assert_mod,
    "punycode": { decode: __id, encode: __id, toASCII: __id, toUnicode: __id, ucs2: { decode: (s) => s.split(""), encode: (a) => a.join("") }, version: "2.3.1" },
    "http": __http_mod, "https": __http_mod, "url": { parse: __url_parse, format: (u) => u.href || String(u) },
    "stream": { Readable: __EventEmitter, Writable: __EventEmitter, Duplex: __EventEmitter, Transform: __EventEmitter, PassThrough: __EventEmitter, Stream: __EventEmitter },
    "timers": { setTimeout, setInterval, clearTimeout, clearInterval, setImmediate: (cb) => { __keep_resident = true; return setTimeout(cb, 0); } },
};
var __as_file = (p) => (__host_file_exists(p + "/index.js") ? p + "/index.js" : p);
function __resolve_module(spec, from_dir) {
    if (/^(\.|\/|\\|[a-zA-Z]:)/.test(spec)) {
        let b = __path.normalize(from_dir + "/" + spec);
        for (let t of [b, b + ".js", b + ".json", b + "/index.js", b + "/package.json"]) if (__host_file_exists(t)) return __as_file(t);
        return null;
    }
    if (spec === "graceful-fs" || spec === "pulpit-kit" || spec === "pulpit-extension-kit") return null;
    let nm = __EXT_ROOT + "/node_modules/" + spec, pkg = nm + "/package.json", tries = [];
    if (__host_file_exists(pkg)) try { let pj = JSON.parse(__host_read_file(pkg)); if (pj && pj.main) tries.push(nm + "/" + pj.main); } catch (_) {}
    tries.push(nm + "/index.js", nm + "/dist/index.js", nm + "/lib/index.js", nm + ".js");
    for (let t of tries) if (__host_file_exists(t)) return __as_file(t);
    return null;
}
function __load_module(abs_path) {
    if (__module_cache[abs_path] !== undefined) return __module_cache[abs_path].exports;
    let code = __host_read_file(abs_path);
    if (code === null) throw new Error("cannot read module file: " + abs_path);
    if (abs_path.endsWith(".json")) return (__module_cache[abs_path] = { exports: JSON.parse(code) }).exports;
    let m = { exports: {} }, dir = __path.dirname(abs_path); __module_cache[abs_path] = m;
    let req = (spec) => {
        let r = __resolve_module(spec, dir);
        if (r !== null) return __load_module(r);
        if (__builtin_modules[spec] !== undefined) return __builtin_modules[spec];
        throw new Error("pulpit-ext: module '" + spec + "' is not available (package " + __EXT_PACKAGE + ")");
    };
    let fn = new Function("exports", "require", "module", "__filename", "__dirname", code + "\n");
    __module_stack.push(abs_path);
    try { fn.call(m.exports, m.exports, req, m, abs_path, dir); }
    catch (e) { throw new Error("loading [" + __module_stack.join(" > ") + "]: " + __err(e)); }
    finally { __module_stack.pop(); }
    return m.exports;
}
function __require_entry() {
    let inst = __ext_exports = __load_module(__EXT_ROOT + "/index.js");
    if (typeof inst === "function") inst = inst({ dialog: __electron.dialog, setValue: (o) => __pending_set_values.push(o), log: __kit_log });
    if (inst && inst.default && typeof inst.default === "object") inst = inst.default;
    if (!inst || (typeof inst.execute !== "function" && typeof inst.initExtension !== "function")) throw new Error("entry did not produce an extension instance");
    return (__ext_instance = inst);
}
