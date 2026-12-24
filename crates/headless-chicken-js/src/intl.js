// `Intl` in English: dates, numbers, plurals, lists and relative times.
// QuickJS has none of it, and one missing constructor stops a whole app.
// Every locale is accepted; en-GB (and other English outside the US) puts the
// day first and uses a 24-hour clock, everything else is written as en-US.
// Loaded the first time a page touches `Intl` or a `toLocale…` method.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { F } = I;
  const NBSP = "\u00a0";
  const DAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
  const MONTHS = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
  ];
  const range = (msg) => new RangeError(msg);
  const pad = (n, width = 2) => String(n).padStart(width, "0");
  const join = (parts) => parts.map((p) => p.value).join("");

  function canonical(locales) {
    const list = locales === undefined ? [] : typeof locales === "string" ? [locales] : [...locales].map(String);
    return list.map((tag) => {
      if (!/^[A-Za-z]{2,8}([-_][A-Za-z0-9]{1,8})*$/.test(tag)) throw range(`Incorrect locale information provided`);
      return tag
        .split(/[-_]/)
        .map((s, i) => (i === 0 ? s.toLowerCase() : s.length === 2 ? s.toUpperCase() : s.length === 4 ? s[0].toUpperCase() + s.slice(1).toLowerCase() : s))
        .join("-");
    });
  }
  const pick = (locales) => canonical(locales).find((tag) => /^en(-|$)/.test(tag)) ?? "en-US";
  function choice(options, name, allowed, fallback) {
    const v = options[name];
    if (v === undefined) return fallback;
    if (!allowed.includes(String(v))) throw range(`Value ${v} out of range for Intl options property ${name}`);
    return String(v);
  }
  function digits(options, name, min, max, fallback) {
    if (options[name] === undefined) return fallback;
    const v = Math.floor(Number(options[name]));
    if (!(v >= min && v <= max)) throw range(`${name} value is out of range.`);
    return v;
  }
  class Base {
    static supportedLocalesOf(locales) {
      return canonical(locales).filter((tag) => /^en(-|$)/.test(tag));
    }
  }

  // ---------------------------------------------------------------- dates
  // [zone name, seconds east of UTC, abbreviation] at a moment.
  function zoneAt(zone, ms) {
    const found = F.zone(zone, ms);
    if (!found) throw range(`Invalid time zone specified: ${zone}`);
    return [found[0], Number(found[1]), found[2]];
  }
  const TEXT = ["narrow", "short", "long"];
  const NUM = ["numeric", "2-digit"];
  const FIELDS = {
    weekday: TEXT, era: TEXT, year: NUM, month: [...NUM, ...TEXT], day: NUM, dayPeriod: TEXT, hour: NUM, minute: NUM, second: NUM,
    timeZoneName: ["short", "long", "shortOffset", "longOffset", "shortGeneric", "longGeneric"],
  };
  const STYLES = ["full", "long", "medium", "short"];
  const DATE_FIELDS = ["weekday", "year", "month", "day"];
  const TIME_FIELDS = ["dayPeriod", "hour", "minute", "second", "fractionalSecondDigits"];

  class DateTimeFormat extends Base {
    #o;
    #dayFirst;
    #bound;
    // `need` and `fill` say which fields a `toLocale…String` call shows.
    constructor(locales, options = {}, need = "any", fill = "date") {
      super();
      options ??= {};
      const locale = pick(locales);
      this.#dayFirst = !/^en(-US)?$/.test(locale);
      const o = { locale, calendar: "gregory", numberingSystem: "latn" };
      o.timeZone = zoneAt(options.timeZone === undefined ? null : String(options.timeZone), 0)[0];
      for (const [name, allowed] of Object.entries(FIELDS)) {
        const v = choice(options, name, allowed);
        if (v !== undefined) o[name] = v;
      }
      const fraction = digits(options, "fractionalSecondDigits", 1, 3);
      if (fraction) o.fractionalSecondDigits = fraction;
      const dateStyle = choice(options, "dateStyle", STYLES);
      const timeStyle = choice(options, "timeStyle", STYLES);
      const has = (names) => names.some((n) => o[n] !== undefined);
      if (dateStyle || timeStyle) {
        if (has([...DATE_FIELDS, ...TIME_FIELDS])) throw new TypeError("Can't set option when dateStyle or timeStyle is used");
        if (dateStyle) o.dateStyle = dateStyle;
        if (timeStyle) o.timeStyle = timeStyle;
      } else if (!((need !== "time" && has(DATE_FIELDS)) || (need !== "date" && has(TIME_FIELDS)))) {
        if (fill !== "time") o.year = o.month = o.day = "numeric";
        if (fill !== "date") o.hour = o.minute = o.second = "numeric";
      }
      if (o.hour || timeStyle) {
        const cycle = choice(options, "hourCycle", ["h11", "h12", "h23", "h24"]);
        o.hourCycle = options.hour12 !== undefined ? (options.hour12 ? "h12" : "h23") : (cycle ?? (this.#dayFirst ? "h23" : "h12"));
        o.hour12 = o.hourCycle === "h12" || o.hourCycle === "h11";
      }
      this.#o = o;
    }
    resolvedOptions() {
      return { ...this.#o };
    }
    get format() {
      return (this.#bound ??= (date) => join(this.formatToParts(date)));
    }
    formatRange(a, b) {
      const [from, to] = [this.format(a), this.format(b)];
      return from === to ? from : `${from} – ${to}`;
    }
    formatToParts(date) {
      const ms = date === undefined ? Date.now() : Number(date);
      if (!Number.isFinite(ms) || Math.abs(ms) > 8.64e15) throw range("Invalid time value");
      const [, offset, abbreviation] = zoneAt(this.#o.timeZone, ms);
      const t = new Date(ms + offset * 1000);
      const o = this.#expand();
      const datePart = this.#date(o, t);
      const timePart = this.#time(o, t, offset, abbreviation);
      if (!datePart.length || !timePart.length) return [...datePart, ...timePart];
      const at = o.month === "long" && !o.fractionalSecondDigits;
      return [...datePart, { type: "literal", value: at ? " at " : ", " }, ...timePart];
    }
    // Turns dateStyle and timeStyle into fields.
    #expand() {
      const o = { ...this.#o };
      if (o.dateStyle) {
        const short = o.dateStyle === "short";
        o.day = short && this.#dayFirst ? "2-digit" : "numeric";
        o.month = short ? (this.#dayFirst ? "2-digit" : "numeric") : o.dateStyle === "medium" ? "short" : "long";
        o.year = short && !this.#dayFirst ? "2-digit" : "numeric";
        if (o.dateStyle === "full") o.weekday = "long";
      }
      if (o.timeStyle) {
        o.hour = o.minute = "numeric";
        if (o.timeStyle !== "short") o.second = "numeric";
        if (o.timeStyle === "long" || o.timeStyle === "full") o.timeZoneName = "short";
      }
      return o;
    }
    #date(o, t) {
      const named = (list, i, style) => (style === "long" ? list[i] : style === "short" ? list[i].slice(0, 3) : list[i][0]);
      const text = TEXT.includes(o.month);
      // Day-first numeric dates always have two digits: 05/03/2026.
      const wide = this.#dayFirst && !text && o.month && o.day;
      const part = {};
      if (o.weekday) part.weekday = named(DAYS, t.getUTCDay(), o.weekday);
      if (o.year) {
        const y = t.getUTCFullYear();
        part.year = o.year === "2-digit" ? pad(((y % 100) + 100) % 100) : String(y);
      }
      if (o.month) {
        const m = t.getUTCMonth();
        part.month = text ? named(MONTHS, m, o.month) : o.month === "2-digit" || wide ? pad(m + 1) : String(m + 1);
        if (this.#dayFirst && o.month === "short" && m === 8) part.month = "Sept";
      }
      if (o.day) part.day = o.day === "2-digit" || wide ? pad(t.getUTCDate()) : String(t.getUTCDate());
      const out = [];
      const add = (type, separator) => {
        if (part[type] === undefined) return;
        if (out.length) out.push({ type: "literal", value: separator });
        out.push({ type, value: part[type] });
      };
      add("weekday", "");
      const afterWeekday = this.#dayFirst && !part.year ? " " : ", ";
      if (text) {
        if (this.#dayFirst) {
          add("day", afterWeekday);
          add("month", part.day ? " " : afterWeekday);
          add("year", " ");
        } else {
          add("month", afterWeekday);
          add("day", " ");
          add("year", part.day ? ", " : " ");
        }
      } else {
        const [a, b] = this.#dayFirst ? ["day", "month"] : ["month", "day"];
        add(a, afterWeekday);
        add(b, part[a] ? "/" : afterWeekday);
        add("year", part[a] || part[b] ? "/" : afterWeekday);
      }
      return out;
    }
    #time(o, t, offset, abbreviation) {
      const out = [];
      const add = (type, value, separator) => {
        if (out.length) out.push({ type: "literal", value: separator });
        out.push({ type, value });
      };
      if (o.hour) {
        const h = t.getUTCHours();
        const shown = { h11: h % 12, h12: h % 12 || 12, h23: h, h24: h || 24 }[o.hourCycle];
        add("hour", o.hour === "2-digit" || !o.hour12 ? pad(shown) : String(shown), "");
      }
      if (o.minute) add("minute", o.hour || o.second || o.minute === "2-digit" ? pad(t.getUTCMinutes()) : String(t.getUTCMinutes()), ":");
      if (o.second) add("second", o.minute || o.second === "2-digit" ? pad(t.getUTCSeconds()) : String(t.getUTCSeconds()), ":");
      if (o.fractionalSecondDigits) add("fractionalSecond", pad(t.getUTCMilliseconds(), 3).slice(0, o.fractionalSecondDigits), ".");
      if (o.hour && o.hour12) {
        const half = t.getUTCHours() < 12 ? "AM" : "PM";
        add("dayPeriod", this.#dayFirst ? half.toLowerCase() : half, " ");
      }
      if (o.timeZoneName) {
        const minutes = Math.abs(offset) / 60;
        const [h, m] = [Math.floor(minutes / 60), Math.floor(minutes % 60)];
        const sign = offset < 0 ? "-" : "+";
        const long = o.timeZoneName === "longOffset";
        const gmt = offset === 0 ? "GMT" : `GMT${sign}${long ? pad(h) : h}${m || long ? ":" + pad(m) : ""}`;
        const known = /^(UTC|[ECMP][SD]T|AK[SD]T|HST)$/.test(abbreviation) && !/Offset$/.test(o.timeZoneName);
        add("timeZoneName", known ? abbreviation : gmt, " ");
      }
      return out;
    }
  }

  // -------------------------------------------------------------- numbers
  const SYMBOLS = {
    USD: "$", EUR: "€", GBP: "£", JPY: "¥", INR: "₹", CNY: "CN¥", KRW: "₩", BRL: "R$", CAD: "CA$", AUD: "A$", MXN: "MX$", NZD: "NZ$",
    HKD: "HK$", ILS: "₪", VND: "₫", TWD: "NT$", XAF: "FCFA", XOF: "F" + NBSP + "CFA", PHP: "₱",
  };
  const NO_CENTS = ["JPY", "KRW", "VND", "XAF", "XOF", "CLP", "ISK", "UGX", "RWF", "PYG"];
  const UNITS = {
    kilometer: "km", meter: "m", centimeter: "cm", millimeter: "mm", mile: "mi", foot: "ft", inch: "in", kilogram: "kg", gram: "g", pound: "lb",
    ounce: "oz", liter: "L", milliliter: "mL", byte: "byte", kilobyte: "kB", megabyte: "MB", gigabyte: "GB", terabyte: "TB", bit: "bit",
    second: "sec", minute: "min", hour: "hr", day: "day", week: "wk", month: "mth", year: "yr", millisecond: "ms", "kilometer-per-hour": "km/h",
    "mile-per-hour": "mph",
  };
  const COMPACT = [[1e12, "T", "trillion"], [1e9, "B", "billion"], [1e6, "M", "million"], [1e3, "K", "thousand"]];

  // toPrecision, with ties decided by the digits a person sees.
  function significant(x, count) {
    const [mantissa, exponent] = x.toExponential().split("e");
    return Number(fixed(Number(mantissa), 0, count - 1) + "e" + exponent);
  }
  // Digits of a finite number ≥ 0 without an exponent, rounded half up.
  function fixed(x, min, max) {
    let s = x >= 1e21 ? BigInt(x).toString() : x.toFixed(max);
    // toFixed rounds the binary value: 1.005 is stored as 1.00499….
    const shown = String(x);
    if (x < 1e21 && !shown.includes("e")) {
      const [whole, frac = ""] = shown.split(".");
      if (frac.length > max && frac[max] === "5" && Number(s) < x) {
        s = (Number(whole + frac.slice(0, max)) + 1).toString().padStart(max + 1, "0");
        if (max) s = s.slice(0, -max) + "." + s.slice(-max);
      }
    }
    if (!s.includes(".")) return s + (min ? "." + "0".repeat(min) : "");
    let [whole, frac] = s.split(".");
    while (frac.length > min && frac.endsWith("0")) frac = frac.slice(0, -1);
    return frac ? whole + "." + frac : whole;
  }

  class NumberFormat extends Base {
    #o;
    #bound;
    constructor(locales, options = {}) {
      super();
      options ??= {};
      const o = { locale: pick(locales), numberingSystem: "latn" };
      o.style = choice(options, "style", ["decimal", "percent", "currency", "unit"], "decimal");
      if (o.style === "currency") {
        if (options.currency === undefined) throw new TypeError("Currency code is required with currency style.");
        o.currency = String(options.currency).toUpperCase();
        if (!/^[A-Z]{3}$/.test(o.currency)) throw range(`Invalid currency code : ${options.currency}`);
        o.currencyDisplay = choice(options, "currencyDisplay", ["code", "symbol", "narrowSymbol", "name"], "symbol");
        o.currencySign = choice(options, "currencySign", ["standard", "accounting"], "standard");
      }
      if (o.style === "unit") {
        if (options.unit === undefined) throw new TypeError("Unit is required with unit style.");
        o.unit = String(options.unit);
        o.unitDisplay = choice(options, "unitDisplay", TEXT, "short");
      }
      o.notation = choice(options, "notation", ["standard", "scientific", "engineering", "compact"], "standard");
      if (o.notation === "compact") o.compactDisplay = choice(options, "compactDisplay", ["short", "long"], "short");
      const compact = o.notation === "compact";
      o.minimumIntegerDigits = digits(options, "minimumIntegerDigits", 1, 21, 1);
      const cents = o.style === "currency" ? (NO_CENTS.includes(o.currency) ? 0 : 2) : 0;
      const given = options.minimumFractionDigits !== undefined || options.maximumFractionDigits !== undefined;
      if (options.minimumSignificantDigits !== undefined || options.maximumSignificantDigits !== undefined) {
        o.minimumSignificantDigits = digits(options, "minimumSignificantDigits", 1, 21, 1);
        o.maximumSignificantDigits = digits(options, "maximumSignificantDigits", o.minimumSignificantDigits, 21, 21);
      } else {
        const max = digits(options, "maximumFractionDigits", 0, 100);
        const min = digits(options, "minimumFractionDigits", 0, 100);
        const low = compact ? 0 : cents;
        const high = o.style === "currency" ? low : o.style === "percent" || compact ? 0 : 3;
        o.minimumFractionDigits = min ?? Math.min(low, max ?? low);
        o.maximumFractionDigits = max ?? Math.max(high, o.minimumFractionDigits);
        if (o.minimumFractionDigits > o.maximumFractionDigits) throw range("maximumFractionDigits value is out of range.");
      }
      Object.defineProperty(o, "roundCompact", { value: compact && !given && !o.maximumSignificantDigits });
      const grouping = options.useGrouping;
      o.useGrouping = grouping === false || grouping === "false" ? false : compact ? "min2" : "auto";
      o.signDisplay = choice(options, "signDisplay", ["auto", "never", "always", "exceptZero", "negative"], "auto");
      this.#o = o;
    }
    resolvedOptions() {
      return { ...this.#o };
    }
    get format() {
      return (this.#bound ??= (n) => join(this.formatToParts(n)));
    }
    formatRange(a, b) {
      return `${this.format(a)}–${this.format(b)}`;
    }
    #digits(x) {
      const o = this.#o;
      if (o.roundCompact) return x < 100 ? String(significant(x, 2)) : fixed(x, 0, 0);
      if (o.maximumSignificantDigits) {
        if (x === 0) return "0";
        const rounded = significant(x, o.maximumSignificantDigits);
        const whole = Math.floor(Math.log10(rounded)) + 1;
        const least = Math.min(100, Math.max(0, o.minimumSignificantDigits - whole));
        return fixed(rounded, least, Math.min(100, Math.max(least, o.maximumSignificantDigits - whole, 0)));
      }
      return fixed(x, o.minimumFractionDigits, o.maximumFractionDigits);
    }
    formatToParts(value) {
      const o = this.#o;
      const big = typeof value === "bigint";
      const n = big ? value : Number(value);
      const negative = big ? n < 0n : n < 0 || Object.is(n, -0);
      const body = [];
      let suffix = null;
      if (!big && Number.isNaN(n)) body.push({ type: "nan", value: "NaN" });
      else if (!big && !Number.isFinite(n)) body.push({ type: "infinity", value: "∞" });
      else {
        let text;
        let exponent = null;
        if (big && o.notation === "standard" && o.style !== "percent" && !o.maximumSignificantDigits) {
          text = String(negative ? -n : n) + (o.minimumFractionDigits ? "." + "0".repeat(o.minimumFractionDigits) : "");
        } else {
          let x = Math.abs(Number(n));
          // Moves the decimal point: 0.07 * 100 is 7.000000000000001.
          if (o.style === "percent" && x) x = Number(x.toExponential().replace(/e(.+)$/, (_, e) => `e${Number(e) + 2}`));
          if (o.notation === "compact") {
            let i = COMPACT.findIndex(([size]) => x >= size);
            if (i > 0 && Number(this.#digits(x / COMPACT[i][0])) >= 1000) i--;
            else if (i < 0 && Number(this.#digits(x)) >= 1000) i = COMPACT.length - 1;
            if (i >= 0) {
              x /= COMPACT[i][0];
              suffix = COMPACT[i];
            }
          } else if (o.notation !== "standard" && x > 0) {
            const step = o.notation === "engineering" ? 3 : 1;
            exponent = Math.floor(Math.floor(Math.log10(x)) / step) * step;
            if (Number(this.#digits(x / 10 ** exponent)) >= 10 ** step) exponent += step;
            x /= 10 ** exponent;
          } else if (o.notation !== "standard") exponent = 0;
          text = this.#digits(x);
        }
        let [whole, frac] = text.split(".");
        whole = whole.padStart(o.minimumIntegerDigits, "0");
        if (o.useGrouping && whole.length > (o.useGrouping === "min2" ? 4 : 3)) {
          whole.replace(/\B(?=(\d{3})+$)/g, ",").split(",").forEach((g, i) => {
            if (i) body.push({ type: "group", value: "," });
            body.push({ type: "integer", value: g });
          });
        } else body.push({ type: "integer", value: whole });
        if (frac) body.push({ type: "decimal", value: "." }, { type: "fraction", value: frac });
        if (exponent !== null) {
          body.push({ type: "exponentSeparator", value: "E" });
          if (exponent < 0) body.push({ type: "exponentMinusSign", value: "-" });
          body.push({ type: "exponentInteger", value: String(Math.abs(exponent)) });
        }
        if (suffix) {
          if (o.compactDisplay === "long") body.push({ type: "literal", value: " " });
          body.push({ type: "compact", value: suffix[o.compactDisplay === "long" ? 2 : 1] });
        }
      }
      const zero = !body.some((p) => /[1-9∞]/.test(p.value));
      const signs = {
        auto: negative ? "-" : "",
        never: "",
        always: negative ? "-" : "+",
        exceptZero: zero ? "" : negative ? "-" : "+",
        negative: negative && !zero ? "-" : "",
      };
      const sign = signs[o.signDisplay];
      const one = join(body) === "1";
      const out = [...body];
      if (o.style === "percent") out.push({ type: "percentSign", value: "%" });
      if (o.style === "unit") {
        const long = o.unitDisplay === "long";
        const short = UNITS[o.unit] ?? o.unit;
        const plural = !one && (long || /^(day|wk|mth|yr)$/.test(short)) ? "s" : "";
        if (o.unitDisplay !== "narrow") out.push({ type: "literal", value: " " });
        out.push({ type: "unit", value: (long ? o.unit.replace(/-per-/, " per ") : short) + plural });
      }
      if (o.style === "currency") {
        if (o.currencyDisplay === "name") out.push({ type: "literal", value: " " }, { type: "currency", value: o.currency });
        else {
          let symbol = o.currencyDisplay === "code" ? o.currency : (SYMBOLS[o.currency] ?? o.currency);
          if (o.currencyDisplay === "narrowSymbol") symbol = o.currency === "NGN" ? "₦" : symbol.replace(/^[A-Z]+(?=[$¥])/, "");
          if (o.locale === "en-NG" && o.currency === "NGN" && o.currencyDisplay === "symbol") symbol = "₦";
          if (/[A-Za-z]$/.test(symbol)) out.unshift({ type: "literal", value: NBSP });
          out.unshift({ type: "currency", value: symbol });
        }
        if (sign === "-" && o.currencySign === "accounting") {
          return [{ type: "literal", value: "(" }, ...out, { type: "literal", value: ")" }];
        }
      }
      if (sign) out.unshift({ type: sign === "-" ? "minusSign" : "plusSign", value: sign });
      return out;
    }
  }

  // ---------------------------------------------------------------- words
  class PluralRules extends Base {
    #o;
    #number;
    constructor(locales, options = {}) {
      super();
      this.#o = { locale: pick(locales), type: choice(options, "type", ["cardinal", "ordinal"], "cardinal") };
      this.#number = new NumberFormat(locales, { ...options, style: "decimal", useGrouping: false });
    }
    select(value) {
      const n = Math.abs(Number(value));
      if (this.#o.type === "cardinal") return this.#number.format(n) === "1" ? "one" : "other";
      const [ten, hundred] = [n % 10, n % 100];
      if (ten === 1 && hundred !== 11) return "one";
      if (ten === 2 && hundred !== 12) return "two";
      if (ten === 3 && hundred !== 13) return "few";
      return "other";
    }
    resolvedOptions() {
      return { ...this.#o, pluralCategories: this.#o.type === "cardinal" ? ["one", "other"] : ["few", "one", "two", "other"] };
    }
  }

  const NEAR = {
    day: ["yesterday", "today", "tomorrow"],
    second: [null, "now", null],
    ...Object.fromEntries(["year", "quarter", "month", "week", "hour", "minute"].map((u) => [u, [`last ${u}`, `this ${u}`, `next ${u}`]])),
  };
  NEAR.hour[0] = NEAR.hour[2] = NEAR.minute[0] = NEAR.minute[2] = null;
  const SHORT_UNITS = { year: "yr.", quarter: "qtr.", month: "mo.", week: "wk.", day: "day", hour: "hr.", minute: "min.", second: "sec." };
  class RelativeTimeFormat extends Base {
    #o;
    #number;
    constructor(locales, options = {}) {
      super();
      this.#o = {
        locale: pick(locales),
        style: choice(options, "style", ["long", "short", "narrow"], "long"),
        numeric: choice(options, "numeric", ["always", "auto"], "always"),
        numberingSystem: "latn",
      };
      this.#number = new NumberFormat(locales);
    }
    resolvedOptions() {
      return { ...this.#o };
    }
    formatToParts(value, unit) {
      const name = String(unit).replace(/s$/, "");
      if (!(name in NEAR)) throw range(`Invalid unit argument for format() '${unit}'`);
      const n = Number(value);
      if (!Number.isFinite(n)) throw range("Invalid number value");
      const near = this.#o.numeric === "auto" && Math.abs(n) <= 1 ? NEAR[name][n + 1] : null;
      if (near) {
        const unitName = this.#o.style === "long" || name === "hour" || name === "minute" ? name : SHORT_UNITS[name];
        return [{ type: "literal", value: near.replace(name, unitName) }];
      }
      const past = n < 0 || Object.is(n, -0);
      const number = this.#number.formatToParts(Math.abs(n)).map((p) => ({ ...p, unit: name }));
      const plural = Math.abs(n) !== 1;
      const short = SHORT_UNITS[name];
      const word =
        this.#o.style === "long" ? name + (plural ? "s" : "") : plural && (name === "day" || name === "quarter") ? short.replace(/\.?$/, (dot) => "s" + dot) : short;
      return past
        ? [...number, { type: "literal", value: ` ${word} ago` }]
        : [{ type: "literal", value: "in " }, ...number, { type: "literal", value: ` ${word}` }];
    }
    format(value, unit) {
      return join(this.formatToParts(value, unit));
    }
  }

  class ListFormat extends Base {
    #o;
    constructor(locales, options = {}) {
      super();
      this.#o = {
        locale: pick(locales),
        type: choice(options, "type", ["conjunction", "disjunction", "unit"], "conjunction"),
        style: choice(options, "style", ["long", "short", "narrow"], "long"),
      };
    }
    resolvedOptions() {
      return { ...this.#o };
    }
    formatToParts(list) {
      const items = [...list];
      const { type, style, locale } = this.#o;
      const word = type === "disjunction" ? "or" : type === "unit" ? "" : style === "long" ? "and" : "&";
      const comma = type === "unit" && style === "narrow" ? " " : ", ";
      const oxford = /^en(-US)?$/.test(locale);
      return items.flatMap((value, i) => {
        const element = { type: "element", value };
        if (i === 0) return [element];
        let gap = comma;
        if (i === items.length - 1 && word) gap = items.length > 2 && oxford ? `, ${word} ` : ` ${word} `;
        return [{ type: "literal", value: gap }, element];
      });
    }
    format(list) {
      return join(this.formatToParts(list));
    }
  }

  const plain = (s) => s.normalize("NFD").replace(/[\u0300-\u036f]/g, "");
  class Collator extends Base {
    #o;
    #bound;
    constructor(locales, options = {}) {
      super();
      options ??= {};
      this.#o = {
        locale: pick(locales),
        usage: choice(options, "usage", ["sort", "search"], "sort"),
        sensitivity: choice(options, "sensitivity", ["base", "accent", "case", "variant"], "variant"),
        ignorePunctuation: !!options.ignorePunctuation,
        collation: "default",
        numeric: !!options.numeric,
        caseFirst: "false",
      };
    }
    resolvedOptions() {
      return { ...this.#o };
    }
    get compare() {
      return (this.#bound ??= (a, b) => this.#compare(String(a), String(b)));
    }
    #compare(a, b) {
      const { numeric, sensitivity, ignorePunctuation } = this.#o;
      if (ignorePunctuation) [a, b] = [a, b].map((s) => s.replace(/[\p{P}\s]/gu, ""));
      const order = (x, y) => (x < y ? -1 : x > y ? 1 : 0);
      const [x, y] = [plain(a).toLowerCase(), plain(b).toLowerCase()];
      if (numeric) {
        const [p, q] = [x.split(/(\d+)/), y.split(/(\d+)/)];
        for (let i = 0; i < Math.min(p.length, q.length); i++) {
          const d = i % 2 ? Number(p[i]) - Number(q[i]) : order(p[i], q[i]);
          if (d) return Math.sign(d);
        }
        if (p.length !== q.length) return Math.sign(p.length - q.length);
      } else if (x !== y) return order(x, y);
      if (sensitivity === "accent" || sensitivity === "variant") {
        const d = order(a.normalize("NFD").toLowerCase(), b.normalize("NFD").toLowerCase());
        if (d) return d;
      }
      // Lower case sorts before upper case.
      return sensitivity === "case" || sensitivity === "variant" ? -order(plain(a), plain(b)) : 0;
    }
  }

  class Segmenter extends Base {
    #o;
    constructor(locales, options = {}) {
      super();
      this.#o = { locale: pick(locales), granularity: choice(options, "granularity", ["grapheme", "word", "sentence"], "grapheme") };
    }
    resolvedOptions() {
      return { ...this.#o };
    }
    segment(input) {
      input = String(input);
      const { granularity } = this.#o;
      const pattern = {
        grapheme:
          /\r\n|\p{RI}\p{RI}|\p{Emoji}[\p{M}\u200d\ufe0f\u{1f3fb}-\u{1f3ff}]*(?:(?<=\u200d)\p{Emoji}[\p{M}\u200d\ufe0f\u{1f3fb}-\u{1f3ff}]*)*|[^][\p{M}\u200d]*/gu,
        word: /[\p{L}\p{N}\p{M}_]+(?:['’.][\p{L}\p{N}\p{M}_]+)*|\s+|[^]/gu,
        sentence: /[^.!?]*(?:[.!?]+["')\]]*\s*|$)/gu,
      }[granularity];
      const all = function* () {
        for (const m of input.matchAll(pattern)) {
          if (!m[0]) continue;
          const segment = { segment: m[0], index: m.index, input };
          if (granularity === "word") segment.isWordLike = /[\p{L}\p{N}]/u.test(m[0]);
          yield segment;
        }
      };
      return {
        [Symbol.iterator]: all,
        containing: (at = 0) => [...all()].find((s) => at >= s.index && at < s.index + s.segment.length),
      };
    }
  }

  class DisplayNames extends Base {
    #o;
    constructor(locales, options) {
      super();
      if (options?.type === undefined) throw new TypeError("Required option 'type' must not be undefined");
      this.#o = { locale: pick(locales), type: String(options.type), style: "long", fallback: options.fallback ?? "code" };
    }
    resolvedOptions() {
      return { ...this.#o };
    }
    of(code) {
      return this.#o.fallback === "none" ? undefined : String(code);
    }
  }

  class Locale {
    constructor(tag, options = {}) {
      [this.baseName] = canonical(String(tag));
      const parts = this.baseName.split("-");
      this.language = options.language ?? parts[0];
      this.script = options.script ?? parts.find((p, i) => i && p.length === 4);
      this.region = options.region ?? parts.find((p, i) => i && /^([A-Z]{2}|\d{3})$/.test(p));
      this.baseName = [this.language, this.script, this.region].filter(Boolean).join("-");
    }
    toString() {
      return this.baseName;
    }
    maximize() {
      return this;
    }
    minimize() {
      return this;
    }
  }

  // Some code calls these three without `new`, which the standard allows.
  const callable = (C) =>
    new Proxy(C, { apply: (_, __, args) => new C(args[0], args[1]), construct: (_, args, target) => Reflect.construct(C, args.slice(0, 2), target) });
  const Intl = {
    DateTimeFormat: callable(DateTimeFormat),
    NumberFormat: callable(NumberFormat),
    Collator: callable(Collator),
    PluralRules, RelativeTimeFormat, ListFormat, Segmenter, DisplayNames, Locale,
    getCanonicalLocales: canonical,
    supportedValuesOf: () => [],
  };
  Object.defineProperty(Intl, Symbol.toStringTag, { value: "Intl" });

  const dateText = (need, fill) => (date, locales, options) =>
    Number.isNaN(date.getTime()) ? "Invalid Date" : new DateTimeFormat(locales, options, need, fill).format(date);
  I.provide("intl", {
    Intl,
    dateTime: dateText("any", "all"),
    date: dateText("date", "date"),
    time: dateText("time", "time"),
    number: (n, locales, options) => new NumberFormat(locales, options).format(n),
    compare: (a, b, locales, options) => new Collator(locales, options).compare(a, b),
  });
});
