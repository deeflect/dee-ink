"use client";

import { useEffect, useId, useRef } from "react";
import { attachBuilder } from "./builder-controls";
import "./builder.css";

export default function Builder({ small = false }: { small?: boolean }) {
  const root = useRef<HTMLDivElement>(null);
  const id = useId();
  useEffect(() => {
    if (root.current) return attachBuilder(root.current);
  }, [small]);

  const poster = (
    <img src="/builder/builder.png" width={small ? 36 : 48} height={small ? 44 : 58} alt="" draggable={false} />
  );
  if (small) return <span className="ink-builder ink-builder-small">{poster}</span>;

  return (
    <div className="ink-builder" ref={root}>
      <button
        type="button"
        className="ink-builder-home"
        aria-controls={id}
        aria-label="Open Dee’s workshop"
        aria-expanded="false"
      >
        {poster}
        <span className="ink-builder-bust" />
      </button>
      <div className="ink-builder-room" id={id} role="dialog" aria-label="Dee’s workshop" hidden>
        <div className="ink-builder-stage" />
        <div className="ink-builder-grab" />
        <button type="button" className="ink-builder-close" aria-label="Close workshop">
          <svg width="14" height="14" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M18 6 6 18M6 6l12 12" />
          </svg>
          <span>Esc</span>
        </button>
        <button type="button" className="ink-builder-release">
          <svg width="14" height="14" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M12 2v20m3-3-3 3-3-3m10-10 3 3-3 3M2 12h20M5 9l-3 3 3 3m4-10 3-3 3 3" />
          </svg>
          Drag me out
        </button>
      </div>
      <div className="ink-builder-walker" hidden>
        <div className="ink-builder-body" />
        <button type="button" className="ink-builder-hit" aria-label="Return Dee to the portrait" />
      </div>
    </div>
  );
}
