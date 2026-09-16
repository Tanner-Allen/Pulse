import { useEffect, useState } from "react";

/**
 * The dominant colour of a cover, for the hero wash.
 *
 * Spotify tints the top of a page with a colour pulled out of the artwork,
 * and that single trait does more to make a page recognisable than any other.
 * The extraction here deliberately ends somewhere darker and far less
 * saturated than the source: a full-strength album colour would fight the
 * accent, which in this app is the only colour permitted to mean something.
 */

const SAMPLE = 16;
/** Ceilings that keep a loud logo from turning the page into a poster. */
const MAX_SATURATION = 0.3;
const TARGET_LIGHTNESS = 0.19;

function rgbToHsl(r: number, g: number, b: number): [number, number, number] {
  r /= 255;
  g /= 255;
  b /= 255;
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const l = (max + min) / 2;
  if (max === min) return [0, 0, l];
  const d = max - min;
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  let h: number;
  if (max === r) h = ((g - b) / d + (g < b ? 6 : 0)) / 6;
  else if (max === g) h = ((b - r) / d + 2) / 6;
  else h = ((r - g) / d + 4) / 6;
  return [h, s, l];
}

function extract(image: HTMLImageElement): string | null {
  const canvas = document.createElement("canvas");
  canvas.width = SAMPLE;
  canvas.height = SAMPLE;
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  if (!ctx) return null;
  ctx.drawImage(image, 0, 0, SAMPLE, SAMPLE);

  let data: Uint8ClampedArray;
  try {
    data = ctx.getImageData(0, 0, SAMPLE, SAMPLE).data;
  } catch {
    return null; // tainted canvas; only possible if art ever stops being a data URI
  }

  // Average hue as a vector so reds either side of 0° do not cancel out, and
  // weight by saturation so a mostly-grey logo does not vote for a hue it
  // barely has.
  let x = 0;
  let y = 0;
  let satSum = 0;
  let counted = 0;
  for (let i = 0; i < data.length; i += 4) {
    const alpha = data[i + 3] ?? 0;
    if (alpha < 128) continue;
    const [h, s, l] = rgbToHsl(data[i] ?? 0, data[i + 1] ?? 0, data[i + 2] ?? 0);
    // Near-black and near-white pixels carry no usable hue.
    if (l < 0.08 || l > 0.94) continue;
    const angle = h * Math.PI * 2;
    x += Math.cos(angle) * s;
    y += Math.sin(angle) * s;
    satSum += s;
    counted += 1;
  }
  if (counted === 0) return null;

  const hue = ((Math.atan2(y, x) / (Math.PI * 2)) * 360 + 360) % 360;
  const saturation = Math.min(satSum / counted, MAX_SATURATION);
  return `hsl(${hue.toFixed(0)} ${(saturation * 100).toFixed(0)}% ${(
    TARGET_LIGHTNESS * 100
  ).toFixed(0)}%)`;
}

export function useCoverColour(src: string | null | undefined): string | null {
  const [colour, setColour] = useState<string | null>(null);

  useEffect(() => {
    if (!src) {
      setColour(null);
      return;
    }
    let alive = true;
    const image = new Image();
    image.onload = () => {
      if (alive) setColour(extract(image));
    };
    image.onerror = () => alive && setColour(null);
    image.src = src;
    return () => {
      alive = false;
    };
  }, [src]);

  return colour;
}

/** A stable hue for a name, used for genre tiles and monogram fallbacks. */
export function hueFor(name: string): number {
  let hash = 0;
  for (const ch of name) hash = (hash * 31 + ch.charCodeAt(0)) % 360;
  return hash;
}
