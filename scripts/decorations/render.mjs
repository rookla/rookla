// Draws the decorations that ship with the server (avatar frames,
// nameplates, banners) as SVG and renders them to WebP files in
// crates/rookla-server/assets/decorations. Only needed after changing the
// art; the results are checked in. Needs `sharp`, which is no dependency
// of the repository:
//
//   npm install --prefix <some folder> sharp
//   node scripts/decorations/render.mjs <some folder> [name ...]
//
// Servers add each decoration to their gallery once (by name), so changed
// art only reaches new servers; give new art a new name instead.

import { mkdir, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const [prefix, ...only] = process.argv.slice(2);
if (!prefix) throw new Error("usage: render.mjs <folder with sharp installed> [name ...]");
const sharp = createRequire(join(resolve(prefix), "package.json"))("sharp");
const out = fileURLToPath(new URL("../../crates/rookla-server/assets/decorations/", import.meta.url));

const TAU = Math.PI * 2;
const range = (n) => Array.from({ length: n }, (_, i) => i);
const f = (n) => Number(n.toFixed(2));

/** Repeatable random numbers, so the art is the same on every run. */
function random(seed) {
  let a = seed;
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

// Frames: 240 units wide; the avatar is the circle of radius 100 in the
// middle (the client draws frames at 120 % of the avatar's size).
const FRAME = { w: 240, h: 240, scale: 0.8 };
const PLATE = { w: 600, h: 100, scale: 1 };
const BANNER = { w: 960, h: 320, scale: 1 };

const linear = (id, stops, dir = 'x1="0" y1="0" x2="0" y2="1"') =>
  `<linearGradient id="${id}" ${dir}>${stops.map(([o, c, a = 1]) => `<stop offset="${o}" stop-color="${c}" stop-opacity="${a}"/>`).join("")}</linearGradient>`;
const radial = (id, stops, at = "") =>
  `<radialGradient id="${id}" ${at}>${stops.map(([o, c, a = 1]) => `<stop offset="${o}" stop-color="${c}" stop-opacity="${a}"/>`).join("")}</radialGradient>`;
const ring = (r, width, stroke, extra = "") =>
  `<circle cx="120" cy="120" r="${r}" fill="none" stroke="${stroke}" stroke-width="${width}" ${extra}/>`;

/** A rook (tower) standing on (x, y), `h` tall. */
function rook(x, y, h, fill) {
  const w = h * 0.46;
  const top = y - h;
  const p = (dx, dy) => `${f(x + dx * w)},${f(top + dy * h)}`;
  return `<polygon fill="${fill}" points="${[
    p(-0.5, 0), p(-0.28, 0), p(-0.28, 0.09), p(-0.11, 0.09), p(-0.11, 0), p(0.11, 0), p(0.11, 0.09), p(0.28, 0.09),
    p(0.28, 0), p(0.5, 0), p(0.5, 0.22), p(0.34, 0.3), p(0.38, 0.84), p(0.56, 0.9), p(0.56, 1), p(-0.56, 1),
    p(-0.56, 0.9), p(-0.38, 0.84), p(-0.34, 0.3), p(-0.5, 0.22),
  ].join(" ")}"/>`;
}

// `t` runs from 0 to 1 over an animated decoration; everything that
// depends on it has to be back where it started at 1.
const ART = {
  // ---------------------------------------------------------------- frames
  frame_castle: {
    ...FRAME,
    svg: () => {
      const merlons = range(16).map((i) => {
        const a = (i / 16) * 360;
        return `<g transform="rotate(${a} 120 120)"><rect x="108" y="2" width="24" height="18" rx="3" fill="url(#s)" stroke="#3a3850" stroke-width="2"/></g>`;
      });
      const joints = range(32).map(
        (i) => `<line x1="120" y1="14" x2="120" y2="25" stroke="#3a3850" stroke-width="1.6" transform="rotate(${i * 11.25 + 5.6} 120 120)"/>`,
      );
      return `<defs>${linear("s", [[0, "#c9c4d6"], [1, "#8f8aa3"]])}</defs>
        ${merlons.join("")}${ring(101, 15, "#3a3850")}${ring(101, 11.5, "url(#s)")}${joints.join("")}${ring(94.5, 2, "#ffc53d")}
        <path d="M104 206h32v22l-16 10-16-10z" fill="#ffc53d" stroke="#3a3850" stroke-width="2.5" stroke-linejoin="round"/>
        ${rook(120, 230, 20, "#3a3850")}`;
    },
  },
  frame_crown: {
    ...FRAME,
    svg: () => `<defs>${linear("g", [[0, "#fff0b0"], [0.45, "#ffc53d"], [1, "#c77d0a"]])}</defs>
      ${ring(101, 8, "#8a5200")}${ring(101, 5, "url(#g)")}
      <g transform="rotate(-18 120 120)">
        <path d="M70 46 L62 4 L92 24 L120 -6 L148 24 L178 4 L170 46 Q120 32 70 46Z" transform="translate(0 8)" fill="url(#g)" stroke="#8a5200" stroke-width="3.5" stroke-linejoin="round"/>
        <path d="M71 47 Q120 33 169 47" fill="none" stroke="#fff6cf" stroke-width="3" stroke-linecap="round"/>
        <circle cx="120" cy="28" r="6.5" fill="#e5484d" stroke="#8a5200" stroke-width="2"/>
        <circle cx="93" cy="35" r="4.5" fill="#3aa0ff" stroke="#8a5200" stroke-width="2"/>
        <circle cx="147" cy="35" r="4.5" fill="#3ecf8e" stroke="#8a5200" stroke-width="2"/>
      </g>`,
  },
  frame_pixel: {
    ...FRAME,
    frames: 8,
    delay: 110,
    svg: (t) => {
      const rnd = random(7);
      const px = 10;
      const cells = [];
      for (let gy = 0; gy < 24; gy++) {
        for (let gx = 0; gx < 24; gx++) {
          const x = gx * px;
          const y = gy * px;
          const d = Math.hypot(x + 5 - 120, y + 5 - 120);
          const phase = rnd();
          if (d < 97 || d > 119) continue;
          const flicker = 0.5 + 0.5 * Math.sin(TAU * (t + phase));
          if (d > 107 && flicker < 0.45) continue;
          const heat = (119 - d) / 22 + flicker * 0.35;
          const color = heat > 0.95 ? "#ffe27a" : heat > 0.65 ? "#ffb02e" : heat > 0.4 ? "#ff7a1a" : "#e0421b";
          cells.push(`<rect x="${x}" y="${y}" width="${px}" height="${px}" fill="${color}"/>`);
        }
      }
      return `<g shape-rendering="crispEdges">${cells.join("")}</g>`;
    },
  },
  frame_leaves: {
    ...FRAME,
    svg: () => {
      const rnd = random(3);
      const leaf = (i) => {
        const a = (i / 34) * 360;
        const out = i % 2 ? 1 : -1;
        const size = 0.85 + rnd() * 0.35;
        const color = ["#3f8f4f", "#5fb265", "#2f7442", "#86c96f"][Math.floor(rnd() * 4)];
        return `<g transform="rotate(${f(a)} 120 120) translate(120 ${out > 0 ? 17 : 21}) rotate(${out > 0 ? 48 : -42}) scale(${f(size)})">
          <path d="M0 0C5-9 18-10 25 0C18 10 5 9 0 0Z" fill="${color}" stroke="#1f5230" stroke-width="1.5"/><path d="M2 0H20" stroke="#1f5230" stroke-width="1.1" opacity=".7"/></g>`;
      };
      const berries = range(7).map((i) => {
        const a = ((i + 0.35) / 7) * TAU;
        return `<circle cx="${f(120 + Math.cos(a) * 103)}" cy="${f(120 + Math.sin(a) * 103)}" r="5" fill="#e5484d" stroke="#8c1f2b" stroke-width="1.5"/>`;
      });
      return `${ring(101, 4, "#6b4a2b")}${range(34).map(leaf).join("")}${berries.join("")}`;
    },
  },
  frame_orbit: {
    ...FRAME,
    frames: 24,
    delay: 70,
    svg: (t) => {
      const planet = (r, turn, size, fill, trail) => {
        const a = TAU * (t + turn);
        const at = (b) => `${f(120 + Math.cos(b) * r)} ${f(120 + Math.sin(b) * r)}`;
        const tail = range(10).map(
          (i) => `<path d="M${at(a - (i + 1) * 0.07)}A${r} ${r} 0 0 1 ${at(a - i * 0.07)}" stroke="${trail}" stroke-width="${f(size * (1.3 - i * 0.12))}" opacity="${f(0.75 - i * 0.075)}" fill="none"/>`,
        );
        return `${tail.join("")}<circle cx="${at(a).split(" ")[0]}" cy="${at(a).split(" ")[1]}" r="${size}" fill="${fill}"/>`;
      };
      return `<defs>${linear("r", [[0, "#8b7bff"], [1, "#3ad0ff"]], 'x1="0" y1="0" x2="1" y2="1"')}${radial("p", [[0, "#fff3c4"], [1, "#ffb02e"]])}${radial("q", [[0, "#ffe3f3"], [1, "#ff6fb5"]])}</defs>
        ${ring(100, 4, "url(#r)")}${ring(109, 1.4, "#8b7bff", 'stroke-dasharray="3 7" opacity=".8"')}
        ${planet(109, 0, 9, "url(#p)", "#ffc53d")}${planet(109, 0.5, 6, "url(#q)", "#ff6fb5")}`;
    },
  },
  frame_cat: {
    ...FRAME,
    svg: () => {
      const ear = (flip) => `<g transform="${flip ? "translate(240 0) scale(-1 1)" : ""}">
        <path d="M30 74 C24 40 28 16 36 4 C56 12 78 26 92 40 C66 46 46 58 30 74Z" fill="#37324a" stroke="#1d1a2b" stroke-width="3" stroke-linejoin="round"/>
        <path d="M40 58 C36 40 38 26 42 17 C54 22 66 30 75 38 C60 42 49 49 40 58Z" fill="#ff9fb8"/></g>`;
      return `${ring(101, 9, "#1d1a2b")}${ring(101, 5, "#37324a")}${ear(false)}${ear(true)}
        <path d="M196 196 C222 190 236 164 226 142 C222 133 211 137 214 146 C219 163 209 178 190 183" fill="#37324a" stroke="#1d1a2b" stroke-width="3" stroke-linejoin="round"/>`;
    },
  },
  frame_duck: {
    ...FRAME,
    svg: () => `<defs>${linear("w", [[0, "#8fdcff"], [1, "#2f8fe0"]])}${linear("d", [[0, "#ffe677"], [1, "#ffbf1f"]])}</defs>
      ${ring(101, 6, "#2f8fe0")}${ring(101, 3, "#c8efff")}
      <path d="M34 178 Q46 168 58 178 T82 178 T106 178 L100 206 Q66 232 40 204Z" fill="url(#w)" stroke="#1b5fa3" stroke-width="2.5" stroke-linejoin="round" transform="translate(-22 14)"/>
      <g transform="translate(6 112)" stroke="#8a5a00" stroke-width="2.6" stroke-linejoin="round">
        <path d="M4 60 C2 46 14 44 24 50 C34 54 44 54 50 48 C40 42 36 32 40 22 C46 6 70 4 78 20 C84 32 80 42 74 48 C84 60 80 82 58 86 C32 90 8 82 4 60Z" fill="url(#d)"/>
        <path d="M79 25 C88 22 97 25 99 30 C95 37 86 38 79 36Z" fill="#ff8a2b"/>
        <path d="M24 64 C34 74 50 72 54 60" fill="none"/>
        <circle cx="66" cy="24" r="4.2" fill="#2b2133" stroke="none"/><circle cx="67.5" cy="22.5" r="1.4" fill="#fff" stroke="none"/>
      </g>
      <path d="M8 196 Q20 188 32 196 T56 196 T80 196 T100 192" fill="none" stroke="#e6f8ff" stroke-width="5" stroke-linecap="round"/>`,
  },

  // ------------------------------------------------------------ nameplates
  // Names stand on the left, so the picture gets denser to the right.
  plate_galaxy: {
    ...PLATE,
    frames: 12,
    delay: 130,
    svg: (t) => {
      const rnd = random(11);
      const stars = range(90).map(() => {
        const x = 600 * Math.pow(rnd(), 0.6);
        const a = 0.35 + 0.65 * (0.5 + 0.5 * Math.sin(TAU * (t + rnd())));
        return `<circle cx="${f(x)}" cy="${f(rnd() * 100)}" r="${f(0.5 + rnd() * 1.4)}" fill="#fff" opacity="${f(a)}"/>`;
      });
      return `<defs>${linear("b", [[0, "#151233"], [0.6, "#2c1c5c"], [1, "#4a1f6e"]], 'x1="0" y1="0" x2="1" y2="0"')}
        ${radial("n", [[0, "#ff8ad4", 0.85], [0.4, "#8b5cf6", 0.5], [1, "#8b5cf6", 0]])}${radial("m", [[0, "#5ad1ff", 0.6], [1, "#5ad1ff", 0]])}
        ${radial("c", [[0, "#fff6d8"], [0.3, "#ffc9ec", 0.8], [1, "#ff8ad4", 0]])}</defs>
        <rect width="600" height="100" fill="url(#b)"/>
        <ellipse cx="480" cy="52" rx="170" ry="40" fill="url(#n)" transform="rotate(-12 480 52)"/>
        <ellipse cx="360" cy="80" rx="130" ry="40" fill="url(#m)"/>
        <ellipse cx="485" cy="50" rx="34" ry="13" fill="url(#c)" transform="rotate(-12 485 50)"/>${stars.join("")}`;
    },
  },
  plate_embers: {
    ...PLATE,
    frames: 16,
    delay: 90,
    svg: (t) => {
      const rnd = random(23);
      const sparks = range(60).map(() => {
        const x = 600 * Math.pow(rnd(), 0.5);
        const p = (t + rnd()) % 1;
        const sway = rnd() * TAU;
        const r = 0.9 + rnd() * 2.1;
        return `<circle cx="${f(x + Math.sin(sway + p * TAU) * 6)}" cy="${f(108 - p * 120)}" r="${f(r * (1 - p * 0.5))}" fill="${p < 0.4 ? "#ffd977" : "#ff8b3d"}" opacity="${f(Math.sin(p * Math.PI))}"/>`;
      });
      return `<defs>${linear("b", [[0, "#1d1113"], [0.55, "#4a1a12"], [1, "#a53a12"]], 'x1="0" y1="0" x2="1" y2="0"')}
        ${radial("h", [[0, "#ffb02e", 0.8], [1, "#ff5a1a", 0]])}</defs>
        <rect width="600" height="100" fill="url(#b)"/><ellipse cx="520" cy="112" rx="240" ry="62" fill="url(#h)"/>${sparks.join("")}`;
    },
  },
  plate_circuit: {
    ...PLATE,
    svg: () => {
      const rnd = random(5);
      const lines = range(22).map((i) => {
        let x = 600;
        let y = 4 + i * 4.4;
        let d = `M${x} ${f(y)}`;
        const steps = 1 + Math.floor(rnd() * 3);
        for (let s = 0; s < steps; s++) {
          x -= 25 + rnd() * 75;
          d += `H${f(x)}`;
          const dy = (rnd() < 0.5 ? -1 : 1) * 8;
          if (y + dy > 4 && y + dy < 96) {
            y += dy;
            x -= 8;
            d += `L${f(x)} ${f(y)}`;
          }
        }
        x -= 15 + rnd() * 40;
        d += `H${f(x)}`;
        const c = rnd() < 0.3 ? "#ffc53d" : "#37e0c8";
        return `<path d="${d}" fill="none" stroke="${c}" stroke-width="1.5" opacity=".8"/><circle cx="${f(x)}" cy="${f(y)}" r="2.6" fill="#0b2230" stroke="${c}" stroke-width="1.5"/>`;
      });
      return `<defs>${linear("b", [[0, "#0a1722"], [1, "#0f3c48"]], 'x1="0" y1="0" x2="1" y2="0"')}</defs><rect width="600" height="100" fill="url(#b)"/>${lines.join("")}`;
    },
  },
  plate_forest: {
    ...PLATE,
    svg: () => {
      const rnd = random(31);
      const row = (count, base, h, fill) =>
        range(count)
          .map((i) => {
            const x = (i / (count - 1)) * 640 - 20 + rnd() * 14;
            const th = h * (0.65 + rnd() * 0.5) * (0.45 + 0.55 * (x / 600));
            return range(3)
              .map((k) => {
                const top = base - th + k * th * 0.24;
                const w = th * (0.16 + k * 0.09);
                return `<polygon fill="${fill}" points="${f(x)},${f(top)} ${f(x - w)},${f(top + th * 0.42)} ${f(x + w)},${f(top + th * 0.42)}"/>`;
              })
              .join("") + `<rect x="${f(x - 2)}" y="${f(base - th * 0.14)}" width="4" height="${f(th * 0.2)}" fill="${fill}"/>`;
          })
          .join("");
      const flies = range(14).map(() => {
        const x = f(220 + rnd() * 370);
        const y = f(45 + rnd() * 45);
        return `<circle cx="${x}" cy="${y}" r="5" fill="#d8ff7a" opacity=".22"/><circle cx="${x}" cy="${y}" r="1.6" fill="#efffb0"/>`;
      });
      return `<defs>${linear("b", [[0, "#12263a"], [1, "#2b5a60"]])}${radial("m", [[0, "#fdf6d8", 0.55], [1, "#fdf6d8", 0]])}</defs>
        <rect width="600" height="100" fill="url(#b)"/><circle cx="505" cy="26" r="46" fill="url(#m)"/><circle cx="505" cy="26" r="13" fill="#fdf6d8"/>
        ${row(34, 92, 62, "#1f4a4d")}${row(26, 100, 70, "#14343a")}${row(20, 108, 66, "#0b2127")}${flies.join("")}`;
    },
  },
  plate_bubbles: {
    ...PLATE,
    svg: () => {
      const rnd = random(17);
      const colors = ["#ff8fc7", "#ffc53d", "#7ad7ff", "#b79bff", "#7fe3b0"];
      const bubbles = range(46).map(() => {
        const x = 600 * Math.pow(rnd(), 0.55);
        const y = rnd() * 100;
        const r = 4 + rnd() * 17 * (x / 600);
        return `<circle cx="${f(x)}" cy="${f(y)}" r="${f(r)}" fill="${colors[Math.floor(rnd() * 5)]}" opacity=".5"/><circle cx="${f(x - r * 0.35)}" cy="${f(y - r * 0.35)}" r="${f(r * 0.2)}" fill="#fff" opacity=".85"/>`;
      });
      return `<defs>${linear("b", [[0, "#3a2a5e"], [1, "#8a4a9e"]], 'x1="0" y1="0" x2="1" y2="0"')}</defs><rect width="600" height="100" fill="url(#b)"/>${bubbles.join("")}`;
    },
  },

  // --------------------------------------------------------------- banners
  // The avatar covers the lower left corner.
  banner_rooks: {
    ...BANNER,
    svg: () => {
      const rnd = random(41);
      const towers = (count, base, h, fill) =>
        range(count)
          .map((i) => rook((i + 0.5 + (rnd() - 0.5) * 0.5) * (960 / count), base, h * (0.6 + rnd() * 0.6), fill))
          .join("");
      const stars = range(70).map(() => `<circle cx="${f(rnd() * 960)}" cy="${f(rnd() * 170)}" r="${f(0.6 + rnd() * 1.3)}" fill="#fff" opacity="${f(0.3 + rnd() * 0.6)}"/>`);
      return `<defs>${linear("b", [[0, "#1e1e2a"], [0.55, "#47345c"], [1, "#e8894a"]])}${radial("m", [[0, "#ffc53d", 0.6], [1, "#ffc53d", 0]])}</defs>
        <rect width="960" height="320" fill="url(#b)"/>${stars.join("")}<circle cx="690" cy="150" r="130" fill="url(#m)"/><circle cx="690" cy="150" r="44" fill="#ffd977"/>
        ${towers(15, 300, 130, "#6d4663")}${towers(11, 318, 170, "#3f2d4c")}${towers(7, 340, 200, "#1e1e2a")}`;
    },
  },
  banner_aurora: {
    ...BANNER,
    svg: () => {
      const rnd = random(53);
      const stars = range(120).map(() => `<circle cx="${f(rnd() * 960)}" cy="${f(rnd() * 260)}" r="${f(0.5 + rnd() * 1.2)}" fill="#fff" opacity="${f(0.25 + rnd() * 0.6)}"/>`);
      const curtain = (id, base, amp, height, phase) => {
        const y = (x) => base + Math.sin(x / 130 + phase) * amp + Math.sin(x / 57 + phase * 2) * amp * 0.35;
        return range(241)
          .map((i) => {
            const x = i * 4;
            const h = height * (0.7 + 0.3 * Math.sin(x / 23 + phase * 3) * Math.sin(x / 91));
            return `<rect x="${x}" y="${f(y(x) - h)}" width="4.6" height="${f(h)}" fill="url(#${id})"/>`;
          })
          .join("");
      };
      const ridge = (base, amp, seed, fill) =>
        `<path fill="${fill}" d="M0 320 ${range(33).map((i) => `L${i * 30} ${f(base - Math.abs(Math.sin(i * 0.9 + seed)) * amp - Math.abs(Math.sin(i * 2.3 + seed)) * amp * 0.4)}`).join(" ")} L960 320Z"/>`;
      return `<defs>${linear("b", [[0, "#060b1f"], [1, "#12324a"]])}${linear("g", [[0, "#8b5cf6", 0], [0.5, "#38e0a0", 0.35], [1, "#9dffcf", 0.8]])}${linear("v", [[0, "#ff6fb5", 0], [0.6, "#8b5cf6", 0.35], [1, "#5ad1ff", 0.6]])}</defs>
        <rect width="960" height="320" fill="url(#b)"/>${stars.join("")}${curtain("v", 150, 24, 130, 1.2)}${curtain("g", 205, 30, 170, 0.2)}
        ${ridge(280, 46, 1, "#0d2233")}${ridge(305, 34, 4, "#07131f")}`;
    },
  },
  banner_sunset: {
    ...BANNER,
    svg: () => {
      const rows = range(9).map((i) => {
        const y = 200 + 120 * Math.pow((i + 1) / 9, 1.9);
        return `<line x1="0" x2="960" y1="${f(y)}" y2="${f(y)}"/>`;
      });
      const rays = range(41).map((i) => `<line x1="${480 + (i - 20) * 16}" y1="200" x2="${480 + (i - 20) * 120}" y2="320"/>`);
      const cuts = range(6).map((i) => `<rect x="360" y="${130 + i * 12}" width="240" height="${2 + i * 1.3}" fill="#000"/>`);
      return `<defs>${linear("b", [[0, "#1b1046"], [0.6, "#8a2387"], [1, "#ff7a59"]])}${linear("s", [[0, "#ffe45e"], [1, "#ff3d81"]])}${linear("f", [[0, "#3b0f5c"], [1, "#12062e"]])}
        <mask id="m"><rect width="960" height="320" fill="#fff"/>${cuts.join("")}</mask></defs>
        <rect width="960" height="200" fill="url(#b)"/><circle cx="480" cy="140" r="92" fill="url(#s)" mask="url(#m)"/>
        <path d="M0 200 L90 150 150 178 240 120 330 200Z M960 200 L880 140 800 176 730 128 630 200Z" fill="#2a0d4f"/>
        <rect y="200" width="960" height="120" fill="url(#f)"/><g stroke="#ff5fc4" stroke-width="1.6" opacity=".85">${rows.join("")}${rays.join("")}<line x1="0" x2="960" y1="200" y2="200"/></g>`;
    },
  },
  banner_waves: {
    ...BANNER,
    svg: () => {
      const colors = ["#fde7b0", "#ffc53d", "#ff9f43", "#ef6b6b", "#a8447a", "#4b2f6b", "#1e1e2a"];
      const layers = colors.slice(1).map((c, i) => {
        const base = 70 + i * 42;
        const y = (x) => base + Math.sin(x / (120 + i * 13) + i * 1.7) * 26 + Math.sin(x / 61 + i) * 7;
        const d = `M0 320 L0 ${f(y(0))} ${range(97).map((k) => `L${k * 10} ${f(y(k * 10))}`).join(" ")} L960 320Z`;
        return `<path d="${d}" fill="#000" opacity=".1" transform="translate(0 -7)"/><path d="${d}" fill="#000" opacity=".1" transform="translate(0 -3)"/><path d="${d}" fill="${c}"/>`;
      });
      return `<rect width="960" height="320" fill="${colors[0]}"/><circle cx="760" cy="62" r="34" fill="#fff8e2"/>${layers.join("")}`;
    },
  },
};

async function raster({ w, h, scale, svg }, t) {
  const width = Math.round(w * scale);
  const height = Math.round(h * scale);
  const source = `<svg xmlns="http://www.w3.org/2000/svg" width="${w * 2}" height="${h * 2}" viewBox="0 0 ${w} ${h}">${svg(t)}</svg>`;
  return sharp(Buffer.from(source)).resize(width, height).png().toBuffer();
}

await mkdir(out, { recursive: true });
await Promise.all(
  Object.entries(ART)
    .filter(([name]) => !only.length || only.includes(name))
    .map(async ([name, art]) => {
      const frames = await Promise.all(range(art.frames ?? 1).map((i) => raster(art, i / (art.frames ?? 1))));
      const image = frames.length > 1 ? sharp(frames, { join: { animated: true } }) : sharp(frames[0]);
      const data = await image
        .webp({ quality: 82, effort: 5, loop: 0, ...(frames.length > 1 ? { delay: frames.map(() => art.delay) } : {}) })
        .toBuffer();
      await writeFile(join(out, `${name}.webp`), data);
      console.log(name, `${Math.round(data.length / 1024)} KB`);
    }),
);
