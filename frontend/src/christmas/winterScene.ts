type Brush = CanvasRenderingContext2D;
export type Paint = (ctx: Brush, time: number) => void;
type Point = [number, number];

const { sin, cos, PI } = Math;
const clamp = (n: number) => Math.min(1, Math.max(n, 0));
const pulse = (n: number) => 0.5 + 0.5 * sin(n);

// 固定一组不同景深的雪粒，重绘只推进时间，避免逐帧生成随机数造成闪烁。
const particles = Array.from({ length: 300 }, (_, i) => ({
  x: (i * 0.618033989) % 1,
  y: (i * 0.754877666) % 1,
  z: (i * 0.414213562) % 1,
  phase: i * 13.47,
}));

function star(
  ctx: Brush,
  x: number,
  y: number,
  r: number,
  alpha: number,
  turn = 0,
) {
  ctx.save();
  ctx.globalAlpha = clamp(alpha);
  ctx.translate(x, y);
  ctx.rotate(turn);
  ctx.fillStyle = "#fff4c7";
  ctx.beginPath();
  ctx.moveTo(0, -r);
  for (let i = 0; i < 4; i++) {
    ctx.quadraticCurveTo(r * 0.11, -r * 0.11, r, 0);
    ctx.rotate(PI / 2);
  }
  ctx.fill();
  ctx.restore();
}

function glow(ctx: Brush, x: number, y: number, r: number, alpha: number) {
  if (alpha <= 0.02) return;
  const light = ctx.createRadialGradient(x, y, 0, x, y, r);
  light.addColorStop(0, "#fff3c0");
  light.addColorStop(0.3, "#ffbd589e");
  light.addColorStop(1, "#ff952100");
  ctx.globalAlpha = clamp(alpha);
  ctx.fillStyle = light;
  ctx.fillRect(x - r, y - r, r * 2, r * 2);
}

function lights(ctx: Brush, t: number, points: Point[], size: number) {
  ctx.save();
  ctx.globalCompositeOperation = "lighter";
  points.forEach(([x, y], i) => {
    const intensity = pulse(t * (2.1 + (i % 4) * 0.29) - i * 0.98);
    glow(ctx, x, y, size * (1 + intensity), 0.1 + 0.55 * intensity ** 3);
    if (i % 2 === 0)
      star(
        ctx,
        x,
        y,
        size * (0.5 + 0.48 * intensity),
        intensity ** 4,
        0.18 * sin(i + t),
      );
  });
  ctx.restore();
}

function snowflake(
  ctx: Brush,
  x: number,
  y: number,
  radius: number,
  angle: number,
) {
  ctx.save();
  ctx.translate(x, y);
  ctx.rotate(angle);
  ctx.strokeStyle = "#f2faff";
  ctx.lineWidth = radius * 0.17;
  ctx.lineCap = "round";
  ctx.beginPath();
  for (let j = 0; j < 6; j++) {
    ctx.rotate(PI / 3);
    ctx.moveTo(0, 0);
    ctx.lineTo(0, -radius);
    ctx.moveTo(-0.29 * radius, -0.73 * radius);
    ctx.lineTo(0, -0.49 * radius);
    ctx.lineTo(0.29 * radius, -0.73 * radius);
  }
  ctx.stroke();
  ctx.restore();
}

function snowfall(
  ctx: Brush,
  t: number,
  count: number,
  scale = 1,
  cover = false,
) {
  const { width, height } = ctx.canvas;
  ctx.fillStyle = "#f1fbff";
  for (let i = 0; i < count; i++) {
    const p = particles[i];
    const depth = p.z ** 2;
    const drift =
      13 * sin(t * 0.87 + p.phase) * (1 + depth) + 6 * cos(t * 1.12 + i);
    const x =
      ((p.x * (width + 48) + (24 + (11 + 14 * depth) * t + drift) * scale) %
        (width + 48)) -
      24;
    const y =
      ((p.y * (height + 32) + (20 + depth * 64) * scale * t) % (height + 32)) -
      16;
    const clearText = cover
      ? 1 -
        0.86 *
          clamp((Math.max(340, width * 0.31) - Math.abs(x - width / 2)) / 100) *
          clamp((345 - y) / 46)
      : 1;
    ctx.globalAlpha = (0.36 + 0.54 * depth) * clearText;
    if (i % 17 === 0)
      snowflake(ctx, x, y, (6.3 + 5 * p.x) * scale, 0.62 * t + p.phase);
    else {
      ctx.beginPath();
      ctx.arc(x, y, (0.96 + 2.5 * depth) * scale, 0, PI * 2);
      ctx.fill();
    }
  }
}

// 灯光坐标均为对应插画内的坐标，画布随插画缩放，不依赖窗口位置。
export const drawWinterSky: Paint = (ctx, t) => {
  const portrait = ctx.canvas.width < ctx.canvas.height;
  lights(
    ctx,
    t,
    portrait
      ? [
          [32, 343],
          [31, 405],
          [54, 447],
          [16, 436],
          [75, 484],
          [27, 535],
          [88, 543],
          [34, 628],
          [42, 860],
          [491, 442],
          [437, 477],
          [22, 29],
          [523, 30],
        ]
      : [
          [114, 46],
          [75, 163],
          [130, 252],
          [185, 258],
          [199, 348],
          [117, 404],
          [232, 489],
          [133, 535],
          [45, 586],
          [131, 683],
          [1221, 85],
          [1322, 50],
          [1412, 67],
          [1526, 35],
          [1597, 150],
          [1611, 184],
          [1598, 757],
          [1487, 400],
          [1311, 521],
        ],
    portrait ? 14 : 21,
  );
  snowfall(ctx, t, portrait ? 128 : 296, 1, true);
  for (let i = 0; i < (portrait ? 40 : 74); i++) {
    const p = particles[i];
    const h = (p.y + t * (0.06 + 0.08 * p.z)) % 1;
    const x =
      ctx.canvas.width / 2 +
      cos(p.phase) * ((portrait ? 156 : 212) + 56 * sin(h * 3 + i)) +
      sin(1.7 * t + i) * 15;
    const y = portrait ? 632 - h * 309 : 710 - h * 365;
    const a = sin(PI * h) * (0.45 + 0.55 * pulse(2 * t + i));
    glow(ctx, x, y, 5 + 8 * p.z, a * 0.85);
    star(ctx, x, y, 2 + 5 * p.z, a, i + 0.21 * t);
  }
};

export const drawUnwrapping: Paint = (ctx, t) => {
  ctx.globalCompositeOperation = "lighter";
  const flash = clamp((t - 0.12) / 0.85);
  glow(ctx, 512, 380, 105 + flash * 490, 0.94 * sin(PI * flash));
  for (let i = 0; i < 142; i++) {
    const p = particles[i],
      progress = clamp((t - 0.08 - 0.17 * p.x) / 1.12);
    const spread = (170 + 580 * p.z) * progress;
    const x = 512 + cos(p.phase) * spread;
    const y =
      380 - (0.32 + Math.abs(sin(p.phase))) * spread + 398 * progress ** 2;
    const a = sin(PI * progress);
    glow(ctx, x, y, 12, a * 0.7);
    star(ctx, x, y, 3 + 10 * p.y, a, p.phase + progress * 5);
  }
};

export const drawGarland: Paint = (ctx, t) => {
  ctx.translate(-37, -26);
  lights(
    ctx,
    t,
    [
      [292, 130],
      [366, 115],
      [407, 147],
      [445, 123],
      [489, 146],
      [564, 135],
      [635, 165],
      [701, 134],
      [740, 115],
      [823, 114],
      [862, 141],
      [905, 126],
      [944, 160],
      [996, 142],
      [1080, 159],
      [1147, 150],
      [1184, 109],
      [1253, 125],
    ],
    25,
  );
  for (const [x, y] of [
    [700, 231],
    [784, 201],
  ]) {
    const v = pulse(2.4 * t + x);
    glow(ctx, x, y, 36 + 23 * v, 0.28 + 0.5 * v);
    star(ctx, x, y, 16 + 20 * v, v, t * 0.18);
  }
};

export const drawForest: Paint = (ctx, t) => {
  lights(
    ctx,
    t,
    [
      [64, 31],
      [40, 70],
      [53, 62],
      [74, 81],
      [87, 91],
      [24, 100],
      [32, 119],
      [80, 118],
      [46, 123],
    ],
    9,
  );
  snowfall(ctx, t, 72, 0.6);
};

export const drawWreath: Paint = (ctx, t) => {
  lights(
    ctx,
    t,
    [
      [87, 15],
      [105, 21],
      [118, 38],
      [133, 63],
      [129, 90],
      [116, 104],
      [117, 120],
      [24, 111],
      [37, 96],
      [18, 83],
    ],
    8,
  );
  if (t > 1.4) return;
  for (let i = 0; i < 26; i++) {
    const p = particles[i],
      r = 51 + 28 * (1 - (1 - t / 1.4) ** 3);
    star(
      ctx,
      76 + cos(p.phase) * r,
      79 + sin(p.phase) * r,
      3 + p.z * 4,
      sin((PI * t) / 1.4),
      t + i,
    );
  }
};

export const drawSnowGlobe: Paint = (ctx, t) => {
  ctx.save();
  ctx.translate(168, 72);
  ctx.beginPath();
  ctx.arc(0, 0, 62, 0, 2 * PI);
  ctx.clip();
  ctx.fillStyle = "#fff";
  for (let i = 0; i < 105; i++) {
    const p = particles[i];
    const u = p.x * 119 - 60 + sin(t + i) * 5;
    const v = ((p.y * 121 + (8 + p.z * 27) * t) % 121) - 62;
    const turn = -2 * PI * Math.exp(-t * (1.7 + p.z));
    const x = u * cos(turn) - v * sin(turn),
      y = v * cos(turn) + u * sin(turn);
    ctx.globalAlpha = clamp((52 - y) / 12) * (0.48 + 0.52 * p.z);
    ctx.beginPath();
    ctx.arc(x, y, 0.6 + p.z * 1.43, 0, PI * 2);
    ctx.fill();
  }
  ctx.restore();
  star(ctx, 126, 32, 14, pulse(2 * t) ** 4);
};

// 在村庄内单独绘制飞行轨迹、雪橇、两只驯鹿与随步态摆动的腿。
function sleigh(ctx: Brush, t: number, night: boolean) {
  const u = (t % 15) / 6.4;
  if (u >= 1) return;
  const ink = night ? "#ffdf96" : "#78311e";
  ctx.save();
  ctx.translate(-8 + 742 * u, 35 - 13 * sin(PI * u) + 2 * sin(11 * u));
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  const fill = (d: string, color: string) => {
    ctx.fillStyle = color;
    ctx.fill(new Path2D(d));
  };
  const line = (d: string, width: number) => {
    ctx.strokeStyle = ink;
    ctx.lineWidth = width;
    ctx.stroke(new Path2D(d));
  };
  for (let i = 0; i < 42; i++) {
    const distance = (particles[i].x * 100 + t * 27) % 100;
    star(
      ctx,
      -82 - distance,
      7 +
        sin(0.046 * distance + t * 2 + i) * 2 +
        distance * 0.09 * particles[i].y,
      1.7,
      1 - distance / 100,
    );
  }
  line("M-50 3 Q-35 10 -24 2 Q-10 8 5 1", 1);
  for (let i = 0; i < 2; i++) {
    ctx.save();
    ctx.translate(-i * 31, sin(6 * t - i) * 1.4 + i * 1.2);
    fill(
      "M-13 -2 L-18 -6 Q-18 -1 -14 0 C-9 4 -5 4 -1 2 L3 -3 L8 -3 L9 -5 L5 -7 L5 -9 L1 -7 L-2 -3Z",
      ink,
    );
    line(
      "M4 -7 L1 -11 L-3 -13 M2 -10 L2 -14 M0 -11 L-3 -10 M4 -8 L6 -12 L5 -14",
      1.1,
    );
    for (const [px, v] of [
      [-11, -1],
      [-3, 1],
    ]) {
      for (let leg = 0; leg < 2; leg++) {
        ctx.save();
        ctx.translate(px, 1);
        ctx.rotate(-v * (0.87 + sin(t * 7 + i + leg * 2) * 0.58));
        line("M0 0 L0 4 L2 8", 1.35);
        ctx.restore();
      }
    }
    if (!i) fill("M8 -7a2 2 0 1 0 .1 0", "#ff3820");
    ctx.restore();
  }
  ctx.translate(-66, 0);
  fill(
    "M-16 -5 Q-20 -12 -11 -11 Q-7 -14 -4 -7 L3 -4 L10 -3 L15 -7 Q14 4 5 6 L-10 6 Z",
    "#be3830",
  );
  fill("M-7 -6 Q-3 -15 3 -10 L7 -5 L11 -6 L10 0 L-8 -1Z", "#dc3526");
  fill("M2 -14a3.6 3.6 0 1 0 .1 0", "#fff0ce");
  fill("M-3 -13 Q-3 -18 -8 -16 Q2 -21 5 -13Z", "#e23a2e");
  line("M-17 -5 Q0 2 15 -7 M-20 9 L9 9 Q20 9 19 4 M-7 5 L-6 9 M7 6 L8 9", 1.5);
  ctx.restore();
}

function village(ctx: Brush, t: number, night: boolean) {
  lights(
    ctx,
    t,
    [
      [360, 16],
      [351, 38],
      [366, 42],
      [343, 60],
      [366, 59],
      [354, 75],
      [376, 81],
      [337, 82],
      [216, 79],
      [299, 84],
      [397, 82],
      [493, 86],
    ],
    8,
  );
  sleigh(ctx, t, night);
  snowfall(ctx, t, 92, 0.59);
}
export const drawDayVillage: Paint = (ctx, t) => village(ctx, t, false);
export const drawNightVillage: Paint = (ctx, t) => village(ctx, t, true);
