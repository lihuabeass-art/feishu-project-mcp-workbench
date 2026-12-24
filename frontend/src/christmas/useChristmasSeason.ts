import { useCallback, useEffect, useState } from "react";

// 与外观一样，这是本机窗口共享的偏好。年份是值，升级不改变键。
export const giftYearKey = "fstodo.christmas.openedYear";
export const manualYearKey = "fstodo.christmas.manualYear";

function readYear(key: string) {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function christmasYear(date = new Date()) {
  return date.getMonth() === 11 && date.getDate() === 25
    ? String(date.getFullYear())
    : null;
}

export function useChristmasSeason() {
  const [year, setYear] = useState(christmasYear);
  const [openedYear, setOpenedYear] = useState(() => readYear(giftYearKey));
  const [manualYear, setManualYear] = useState(() => readYear(manualYearKey));
  const [replay, setReplay] = useState(false);

  useEffect(() => {
    let timer: number;
    const refresh = () => {
      window.clearTimeout(timer);
      const now = new Date();
      setYear(christmasYear(now));
      const midnight = new Date(
        now.getFullYear(),
        now.getMonth(),
        now.getDate() + 1,
      );
      // 休眠唤醒、跨时区或手动校时可能使原先的午夜定时器过期。
      timer = window.setTimeout(
        refresh,
        Math.min(midnight.getTime() - now.getTime(), 60_000),
      );
    };
    const sync = (event: StorageEvent) => {
      if (event.key === giftYearKey || event.key === null)
        setOpenedYear(event.newValue);
      if (event.key === manualYearKey || event.key === null)
        setManualYear(event.newValue);
    };
    refresh();
    window.addEventListener("storage", sync);
    window.addEventListener("focus", refresh);
    window.addEventListener("pageshow", refresh);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("storage", sync);
      window.removeEventListener("focus", refresh);
      window.removeEventListener("pageshow", refresh);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, []);

  // 显式换肤优先。自动切换绝不写入常用风格，次日自然恢复。
  const chooseManually = useCallback(() => {
    const current = christmasYear();
    if (!current) return;
    setManualYear(current);
    localStorage.setItem(manualYearKey, current);
  }, []);

  // 点击即记录，用户在动画期间关窗或重启也不会再收到同一份礼物。
  const unwrapGift = () => {
    if (!year || openedYear === year) return;
    try {
      localStorage.setItem(giftYearKey, year);
    } catch {
      // 存储不可用也能进入工作台，当前会话中不再打断用户。
    }
  };

  return {
    automatic: !!year && manualYear !== year,
    showGift: replay || (!!year && openedYear !== year),
    replayGift: () => setReplay(true),
    unwrapGift,
    dismissGift: () => {
      setReplay(false);
      if (year) setOpenedYear(year);
    },
    chooseManually,
  };
}
