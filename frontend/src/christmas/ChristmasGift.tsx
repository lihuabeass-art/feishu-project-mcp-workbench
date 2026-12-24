import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ChevronRight } from "lucide-react";
import { useScrollIsolation } from "../useScrollIsolation";
import title from "../assets/christmas/greeting.svg";
import { ChristmasCanvas } from "./ChristmasCanvas";
import { drawWinterSky, drawUnwrapping } from "./winterScene";
import "./gift.css";

export function Parcel() {
  return (
    <span className="christmas-parcel" aria-hidden="true">
      <span className="christmas-box" />
      <span className="christmas-lid" />
    </span>
  );
}

export function ChristmasGift({
  onUnwrap,
  onDismiss,
}: {
  onUnwrap: () => void;
  onDismiss: () => void;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const openButton = useRef<HTMLButtonElement>(null);
  const boundary = useScrollIsolation(ref);
  const [opening, setOpening] = useState(false);
  const [portrait, setPortrait] = useState(
    () => window.innerWidth <= window.innerHeight,
  );
  const dismiss = useRef(onDismiss);
  dismiss.current = onDismiss;

  useLayoutEffect(() => {
    const dialog = ref.current!;
    const previous = document.activeElement;
    // 原生顶层同时隔离 Portal、焦点和指针，底下的编辑器和排期会话保持挂载。
    if (dialog.showModal) dialog.showModal();
    else dialog.open = true;
    const resize = () => setPortrait(window.innerWidth <= window.innerHeight);
    const intercept = (event: KeyboardEvent) => {
      // 仅有一个操作。Tab 不应移到 WebView 外壳，导致下一个快捷键落到背景。
      const targetDialog =
        event.target instanceof Element && event.target.closest("dialog[open]");
      if (targetDialog && targetDialog !== dialog) return;
      if (
        event.key === "Tab" ||
        event.key === "Escape" ||
        ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k")
      ) {
        event.preventDefault();
        event.stopPropagation();
        if (event.key === "Tab")
          openButton.current?.focus({ preventScroll: true });
      }
    };
    window.addEventListener("resize", resize);
    window.addEventListener("keydown", intercept, true);
    return () => {
      window.removeEventListener("resize", resize);
      window.removeEventListener("keydown", intercept, true);
      dialog.close?.();
      if (
        previous instanceof HTMLElement &&
        previous.isConnected &&
        (dialog.contains(document.activeElement) ||
          document.activeElement === document.body)
      )
        previous.focus({ preventScroll: true });
    };
  }, []);

  useEffect(() => {
    if (!opening) return;
    // CSS 动画即便被系统打断，也不能把用户留在遮罩之下。
    const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    const finish = () => dismiss.current();
    const timer = window.setTimeout(finish, 1310);
    reduced?.addEventListener?.("change", finish);
    return () => {
      window.clearTimeout(timer);
      reduced?.removeEventListener?.("change", finish);
    };
  }, [opening]);

  const unwrap = () => {
    if (opening) return;
    onUnwrap();
    if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches)
      onDismiss();
    else setOpening(true);
  };

  return (
    <dialog
      ref={boundary}
      className="christmas-gift scroll-isolation-boundary"
      aria-labelledby="christmas-greeting"
      aria-describedby="christmas-wish"
      data-opening={opening}
      onCancel={(event) => event.preventDefault()}
      onKeyDown={(event) => event.stopPropagation()}
    >
      <div className="christmas-night" aria-hidden="true">
        <ChristmasCanvas
          paint={drawWinterSky}
          width={portrait ? 562 : 1677}
          height={938}
        />
      </div>
      <div className="christmas-gift-heading" data-tauri-drag-region="deep">
        <span className="christmas-signature">FSTODO</span>
        <h1 id="christmas-greeting">
          <img src={title} alt="Merry Christmas" draggable={false} />
        </h1>
        <p id="christmas-wish">窗外未必有雪，这里有。</p>
      </div>
      <button
        type="button"
        ref={openButton}
        className="christmas-open"
        onClick={unwrap}
        aria-disabled={opening}
      >
        <Parcel />
        <span className="christmas-open-label">
          拆开礼物 <ChevronRight aria-hidden="true" strokeWidth={2.5} />
        </span>
      </button>
      {opening && (
        <ChristmasCanvas paint={drawUnwrapping} width={1024} height={760} />
      )}
    </dialog>
  );
}
