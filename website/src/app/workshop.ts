import { BufferGeometry, Float32BufferAttribute, Group, LineBasicMaterial, LineSegments } from "three";

export function workshop() {
  const group = new Group();
  const points: number[] = [];
  function addLines(color: number) {
    const geometry = new BufferGeometry();
    geometry.setAttribute("position", new Float32BufferAttribute(points, 3));
    group.add(new LineSegments(geometry, new LineBasicMaterial({ color })));
    points.length = 0;
  }
  for (let i = -6; i <= 6; i++) {
    const p = i * 0.36;
    points.push(p, 0, 1.1, p, 0, -2.9, -2.5, 0, p - 0.8, 2.5, 0, p - 0.8);
  }
  addLines(0xeaeaea);

  // Coordinates start at the near, lower left corner.
  function box(x: number, y: number, z: number, w: number, h: number, d: number) {
    for (const a of [0, 1]) {
      for (const b of [0, 1]) {
        points.push(x, y + a * h, z - b * d, x + w, y + a * h, z - b * d);
        points.push(x + a * w, y, z - b * d, x + a * w, y + h, z - b * d);
        points.push(x + a * w, y + b * h, z, x + a * w, y + b * h, z - d);
      }
    }
  }

  // A-frame ladder.
  for (const x of [-1.14, -0.66]) {
    points.push(x, 0, -0.08, x, 1.51, -0.48, x, 0, -0.88, x, 1.51, -0.48);
    points.push(x, 0.43, -0.19, x, 0.43, -0.77);
  }
  for (let i = 1; i <= 6; i++) box(-1.14, i * 0.24, -0.08 - 0.062 * i, 0.48, 0.024, 0.067);
  box(-1.2, 1.48, -0.38, 0.6, 0.05, 0.2);

  // Workbench, lower shelf, toolbox and sketchbook.
  box(0.44, 0.79, -0.15, 1.36, 0.064, 0.65);
  for (const x of [0.56, 1.63]) {
    for (const z of [-0.23, -0.67]) box(x, 0, z, 0.06, 0.79, 0.06);
  }
  box(0.56, 0.28, -0.23, 1.1, 0.038, 0.5);
  box(1.06, 0.854, -0.35, 0.49, 0.22, 0.28);
  box(1.055, 1.054, -0.345, 0.5, 0.055, 0.29);
  box(1.215, 1.109, -0.47, 0.18, 0.055, 0.04);
  box(1.27, 1.02, -0.325, 0.075, 0.06, 0.025);
  box(0.615, 0.854, -0.295, 0.35, 0.026, 0.28);
  addLines(0x919191);
  return group;
}
