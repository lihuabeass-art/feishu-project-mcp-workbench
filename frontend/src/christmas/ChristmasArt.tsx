import { useState, type CSSProperties, type ReactNode } from "react";
import { useTheme } from "../ThemeProvider";
import ornaments from "../assets/christmas/ornaments.webp";
import landscapes from "../assets/christmas/landscapes.webp";
import { Parcel } from "./ChristmasGift";
import { ChristmasCanvas } from "./ChristmasCanvas";
import {
  drawDayVillage,
  drawForest,
  drawGarland,
  drawNightVillage,
  drawSnowGlobe,
  drawWreath,
} from "./winterScene";

// 两张 1536 × 1024 图集中的独立插画。区域始终与实际控件分开，避免将头像或文字烘入主题。
function illustration(
  url: string,
  x: number,
  y: number,
  width: number,
  height: number,
): CSSProperties {
  return {
    backgroundImage: `url("${url}")`,
    backgroundSize: `${153600 / width}% ${102400 / height}%`,
    backgroundPosition: `${(100 * x) / (1536 - width)}% ${(100 * y) / (1024 - height)}%`,
    backgroundRepeat: "no-repeat",
  };
}

const garland = illustration(ornaments, 37, 26, 1465, 237);
const wreath = illustration(ornaments, 12, 288, 584, 645);
const globe = illustration(ornaments, 596, 292, 910, 426);
const morning = illustration(landscapes, 2, 2, 1532, 276);
const night = illustration(landscapes, 2, 282, 1532, 273);
const morningForest = illustration(landscapes, 0, 559, 766, 465);
const nightForest = illustration(landscapes, 770, 559, 766, 465);

export function ChristmasGarland() {
  const { appearance, giftOpen } = useTheme();
  if (appearance !== "christmas") return null;
  return (
    <div className="christmas-trim" aria-hidden="true">
      <span style={garland}>
        <ChristmasCanvas
          paused={giftOpen}
          paint={drawGarland}
          width={1465}
          height={237}
        />
      </span>
    </div>
  );
}

export function ChristmasForest() {
  const { appearance, resolvedTheme, giftOpen } = useTheme();
  if (appearance !== "christmas") return null;
  return (
    <div className="christmas-forest" aria-hidden="true">
      <span style={resolvedTheme === "dark" ? nightForest : morningForest}>
        <ChristmasCanvas
          paused={giftOpen}
          paint={drawForest}
          width={300}
          height={182}
        />
      </span>
    </div>
  );
}

export function ChristmasVillage({ flight = 0 }: { flight?: number }) {
  const { appearance, resolvedTheme, giftOpen } = useTheme();
  if (appearance !== "christmas") return null;
  const dark = resolvedTheme === "dark";
  return (
    <div className="christmas-village" aria-hidden="true">
      <span style={dark ? night : morning}>
        <ChristmasCanvas
          key={flight}
          paused={giftOpen}
          paint={dark ? drawNightVillage : drawDayVillage}
          width={610}
          height={111}
        />
      </span>
    </div>
  );
}

export function ChristmasPortrait({
  children,
  fly,
  flight,
}: {
  children: ReactNode;
  fly: () => void;
  flight: number;
}) {
  const { giftOpen } = useTheme();
  return (
    <button
      type="button"
      className="christmas-portrait"
      aria-label="点亮花环，放飞圣诞雪橇"
      onClick={fly}
    >
      {children}
      <span
        className="christmas-wreath"
        aria-hidden="true"
        key={flight}
        style={wreath}
      >
        <ChristmasCanvas
          paused={giftOpen}
          paint={drawWreath}
          width={146}
          height={161}
        />
      </span>
    </button>
  );
}

export function ChristmasGlobe() {
  const { giftOpen } = useTheme();
  const [shake, setShake] = useState(0);
  return (
    <button
      type="button"
      className="christmas-globe"
      aria-label="摇一摇雪人水晶球"
      onClick={() => setShake((n) => n + 1)}
    >
      <span key={shake} style={globe} aria-hidden="true">
        <ChristmasCanvas
          paused={giftOpen}
          paint={drawSnowGlobe}
          width={364}
          height={170}
        />
      </span>
    </button>
  );
}

export function ChristmasPoolGift() {
  const [sparkles, setSparkles] = useState(0);
  return (
    <button
      type="button"
      className="christmas-pool-gift"
      aria-label="打开圣诞小礼盒"
      onClick={() => setSparkles((n) => n + 1)}
    >
      <span key={sparkles} data-unwrapped={sparkles > 0} aria-hidden="true">
        <Parcel />
      </span>
    </button>
  );
}
