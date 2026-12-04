export type Terrain =
  | "water"
  | "sand"
  | "grass"
  | "forest"
  | "stone"
  | "snow"
  | "path"
  | "build"
  | "roof";

export interface CellChange {
  x: number;
  z: number;
  terrain: Terrain;
}

export interface DemoCommit {
  hash: string;
  time: string;
  changes: CellChange[];
}

export const WORLD_SIZE = 32;

// A deterministic 32 × 32 chunk atlas for the hero demo. Each commit layers a
// settlement onto the same base terrain, so stepping back through history
// visibly removes structures.
// ~ water / . sand / , grass / f forest / ^ stone / * snow
const BASE_ROWS: readonly string[] = [
  "~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
  "~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
  "~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
  "~~~~~~~~~~~~~~~~~.~~~~~~~~~~~~~~",
  "~~~~~~~~~~~~~.........~~~~~~~~~~",
  "~~~~~~~~~~~...f,,,,^^..~~~~~~~~~",
  "~~~~~~~~~...ffff,,^^^*..~~~~~~~~",
  "~~~~~~~~..ffffff,,^^^**..~~~~~~~",
  "~~~~~~~..ffffff,,,^^^***.~~~~~~~",
  "~~~~~~..fff,,,,,,,^^***...~~~~~~",
  "~~~~~~.fffff,,,,,,^^***.~.~~~~~~",
  "~~~~~..fffff,,,,,,,^^^^.~..~~~~~",
  "~~~~~.ffffff,,,,,,,^^,^..~.~~~~~",
  "~~~~~.fffff,,,,,,,,,^,,.~..~~~~~",
  "~~~~..~~.ff,,,,,,,,,,,,..~.~~~~~",
  "~~~~..~~~.,,,,,,,,,,,,,..~~~~~~~",
  "~~~~....ff,,,,,,,,,,,,,.~~~~~~~~",
  "~~~~.,fffff,,,,,,,,,,,,..~~~~~~~",
  "~~~~..fffff,,,,,,,,,,,,,.~~~~~~~",
  "~~~~~..fffff,,,,,,,,,,,,.~~~~~~~",
  "~~~~~~..ffff,,,,,,,,,,,,.~~~~~~~",
  "~~~~~~~.ffff,,,,,,,,,,,,.~~~~~~~",
  "~~~~~~~.fff,,,,,,,,,,,,,.~~~~~~~",
  "~~~~~~~.fffff,,,,,,,,,,,..~~~~~~",
  "~~~~~~..ffffff,,,,,ff,,,..~~~~~~",
  "~~~~~~~..ffffff,,ffff....~~~~~~~",
  "~~~~~~~~..ffff,,,ff...~~~~~~~~~~",
  "~~~~~~~~~...f,,,,,f.~~~~~~~~~~~~",
  "~~~~~~~~~~~...,,,,..~~~~~~~~~~~~",
  "~~~~~~~~~~~~~......~~~~~~~~~~~~~",
  "~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
  "~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~",
];

const TERRAIN_BY_CHAR: Record<string, Terrain> = {
  "~": "water",
  ".": "sand",
  ",": "grass",
  f: "forest",
  "^": "stone",
  "*": "snow",
  "=": "path",
  "#": "build",
  r: "roof",
};

const baseCells: Terrain[] = BASE_ROWS.flatMap((row) =>
  Array.from(row, (char) => TERRAIN_BY_CHAR[char] ?? "grass"),
);

type CellSpec = readonly [x: number, z: number, terrain: Terrain];

function cells(specs: readonly CellSpec[]): CellChange[] {
  return specs.map(([x, z, terrain]) => ({ x, z, terrain }));
}

const village = cells([
  [13, 14, "roof"],
  [14, 14, "roof"],
  [13, 15, "roof"],
  [14, 15, "roof"],
  [17, 14, "build"],
  [18, 14, "build"],
  [17, 15, "build"],
  [18, 15, "build"],
  [13, 17, "build"],
  [14, 17, "build"],
  [13, 18, "build"],
  [14, 18, "build"],
  [17, 17, "roof"],
  [18, 17, "roof"],
  [17, 18, "roof"],
  [18, 18, "roof"],
  [15, 14, "path"],
  [16, 14, "path"],
  [15, 15, "path"],
  [16, 15, "path"],
  [15, 16, "path"],
  [16, 16, "path"],
  [15, 17, "path"],
  [16, 17, "path"],
  [12, 16, "path"],
  [13, 16, "path"],
  [14, 16, "path"],
  [17, 16, "path"],
  [18, 16, "path"],
  [15, 13, "path"],
  [16, 13, "path"],
  [16, 12, "path"],
  [19, 16, "path"],
  [20, 16, "path"],
  [21, 16, "path"],
  [22, 16, "path"],
  [23, 17, "path"],
  [23, 18, "path"],
  [23, 19, "path"],
  [22, 20, "path"],
]);

const harbor = cells([
  [22, 21, "build"],
  [23, 21, "build"],
  [22, 22, "build"],
  [23, 22, "build"],
  [24, 20, "path"],
  [25, 20, "path"],
  [26, 20, "path"],
  [27, 20, "path"],
  [27, 19, "path"],
  [26, 19, "path"],
  [26, 18, "path"],
  [24, 21, "path"],
  [25, 21, "path"],
]);

const outpost = cells([
  [21, 7, "roof"],
  [22, 7, "roof"],
  [21, 8, "build"],
  [22, 8, "build"],
  [23, 8, "path"],
  [23, 9, "path"],
  [22, 9, "path"],
  [21, 9, "path"],
]);

export const commits: DemoCommit[] = [
  { hash: "4f2a9c1", time: "21:04", changes: village },
  { hash: "b8d17e4", time: "22:18", changes: harbor },
  { hash: "9c6f0a3", time: "23:41", changes: outpost },
];

export function mapAt(commitIndex: number): Terrain[] {
  const map = baseCells.slice();
  const last = Math.min(Math.max(commitIndex, 0), commits.length - 1);
  for (let index = 0; index <= last; index += 1) {
    for (const change of commits[index].changes) {
      map[change.z * WORLD_SIZE + change.x] = change.terrain;
    }
  }
  return map;
}

const SHADES: Record<Terrain, readonly [string, string, string]> = {
  water: ["#f2f2f2", "#ededed", "#f5f5f5"],
  sand: ["#e3e3e3", "#dedede", "#e8e8e8"],
  grass: ["#c9c9c9", "#c3c3c3", "#cfcfcf"],
  forest: ["#969696", "#8f8f8f", "#9d9d9d"],
  stone: ["#666666", "#5e5e5e", "#6e6e6e"],
  snow: ["#fafafa", "#f7f7f7", "#fcfcfc"],
  path: ["#b3b3b3", "#acacac", "#bababa"],
  build: ["#3f3f3f", "#383838", "#464646"],
  roof: ["#222222", "#1b1b1b", "#292929"],
};

function hash2(x: number, z: number): number {
  let h = Math.imul(x + 0x9e3779b9, 374761393) + Math.imul(z, 668265263);
  h = Math.imul(h ^ (h >>> 13), 1274126177);
  return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}

export function terrainColor(terrain: Terrain, x: number, z: number): string {
  const shades = SHADES[terrain];
  return shades[Math.floor(hash2(x, z) * shades.length)] ?? shades[0];
}

function fnv1a(input: string): number {
  let hash = 0x811c9dc5;
  for (let index = 0; index < input.length; index += 1) {
    hash ^= input.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

export function chunkDigest(terrain: Terrain): string {
  return fnv1a(terrain).toString(16).padStart(8, "0");
}
