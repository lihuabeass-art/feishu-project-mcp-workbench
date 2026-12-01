import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import type { WindowAction } from "./displayMode";

export function WindowControls({ action }: { action: (action: WindowAction) => void }) {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    const nativeWindow = getCurrentWindow();
    let active = true;
    const update = () => {
      void nativeWindow.isMaximized().then((value) => {
        if (active) setMaximized(value);
      }).catch(() => { /* 无法读取状态时仍允许切换窗口大小。 */ });
    };
    window.addEventListener("resize", update);
    update();
    return () => {
      active = false;
      window.removeEventListener("resize", update);
    };
  }, []);

  const maximizeLabel = maximized ? "还原窗口" : "最大化窗口";
  return (
    <div className="window-controls" role="group" aria-label="窗口控制">
      <button type="button" className="icon-button" aria-label="最小化窗口" title="最小化窗口" onClick={() => action("minimize")}>
        <Minus size={15} />
      </button>
      <button type="button" className="icon-button" aria-label={maximizeLabel} title={maximizeLabel} onClick={() => action("togglemaximize")}>
        {maximized ? <Copy size={13} /> : <Square size={13} />}
      </button>
      <button type="button" className="icon-button window-close" aria-label="关闭窗口" title="关闭窗口" onClick={() => action("close")}>
        <X size={16} />
      </button>
    </div>
  );
}
