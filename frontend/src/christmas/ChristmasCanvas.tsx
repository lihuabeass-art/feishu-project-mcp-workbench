import { useEffect, useRef } from "react";
import type { Paint } from "./winterScene";

type Props = {
  width: number;
  height: number;
  paint: Paint;
  paused?: boolean;
};

// 插画与控件保留在 DOM，只有局部雪花和灯光需要重绘。时间不进入 React 状态。
export function ChristmasCanvas({ paint, width, height, paused }: Props) {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    if (paused || !window.IntersectionObserver || !window.matchMedia) return;
    const canvas = ref.current!;
    const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    let frame = 0;
    let start = 0;
    let last = 0;
    let visible = false;
    const tick = (now: number) => {
      if (now - last >= 32) {
        if (!start) start = now;
        last = now;
        ctx.clearRect(0, 0, width, height);
        ctx.save();
        paint(ctx, (now - start) / 1000);
        ctx.restore();
      }
      frame = requestAnimationFrame(tick);
    };
    const sync = () => {
      cancelAnimationFrame(frame);
      if (!visible || document.hidden || motion.matches) {
        ctx.clearRect(0, 0, width, height);
        return;
      }
      frame = requestAnimationFrame(tick);
    };
    const observer = new IntersectionObserver(([entry]) => {
      visible = entry.isIntersecting;
      sync();
    });
    observer.observe(canvas);
    motion.addEventListener("change", sync);
    document.addEventListener("visibilitychange", sync);
    return () => {
      observer.disconnect();
      motion.removeEventListener("change", sync);
      document.removeEventListener("visibilitychange", sync);
      cancelAnimationFrame(frame);
      ctx.clearRect(0, 0, width, height);
    };
  }, [height, width, paint, paused]);

  return (
    <canvas
      ref={ref}
      className="christmas-fx"
      width={width}
      height={height}
      aria-hidden="true"
    />
  );
}
