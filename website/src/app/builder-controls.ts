import type { createScene, Place } from "./builder-scene";

type Scene = NonNullable<Awaited<ReturnType<typeof createScene>>>;

export function attachBuilder(root: HTMLElement) {
  const controller = new AbortController();
  const { signal } = controller;
  const motion = matchMedia("(prefers-reduced-motion: reduce)");
  const get = (name: string) => root.querySelector<HTMLElement>(".ink-builder-" + name)!;
  const home = get("home"),
    room = get("room"),
    walker = get("walker");
  const close = get("close"),
    release = get("release"),
    hit = get("hit"),
    grab = get("grab");
  const hosts = { home: get("bust"), room: get("stage"), out: get("body") };
  let scene: Scene | undefined;
  let loading: Promise<void> | undefined;
  let place: Place = "home";
  let pointer: { x: number; y: number } | null = null;
  let press: { id: number; x: number; y: number; offsetX: number; offsetY: number } | null = null;
  let x = 0,
    y = 0,
    direction = 1,
    pause = 0;
  let dragging = false,
    suppressClick = false,
    opening = false,
    visible = true;
  let animation: Animation | undefined;
  let raf = 0,
    last = 0;
  const clampX = (value: number) => Math.max(44, Math.min(innerWidth - 44, value));

  function position() {
    walker.style.transform = "translate3d(" + (x - walker.clientWidth / 2) + "px," + y + "px,0)";
  }

  function draw(dt: number) {
    if (!scene || (motion.matches && place === "home")) return;
    const rect = hosts[place].getBoundingClientRect();
    const dx = pointer ? pointer.x - rect.left - rect.width / 2 : 0;
    const dy = pointer ? pointer.y - rect.top - rect.height * (place === "home" ? 0.47 : 0.2) : 0;
    const moving = place === "out" && !dragging && !press && !motion.matches;
    if (moving) pause -= dt;
    const step = scene.draw(
      dt,
      dx,
      dy,
      !!pointer && !motion.matches,
      dragging,
      moving && pause <= 0 ? direction : 0,
    );
    if (moving) {
      x = clampX(x + step);
      if (pause <= 0 && (direction > 0 ? x >= innerWidth - 44 : x <= 44)) {
        direction *= -1;
        pause = 1.5 + Math.random() * 2;
      }
      position();
    }
  }

  function tick(now: number) {
    raf = 0;
    if (signal.aborted || motion.matches || (!visible && place === "home")) return;
    if (place !== "home" || now - last >= 32) {
      draw(Math.min((now - last) / 1000, 0.05));
      last = now;
    }
    raf = requestAnimationFrame(tick);
  }

  function frame() {
    if (!scene) return;
    if (place === "home" && motion.matches) {
      delete root.dataset.place;
      hosts.home.hidden = true;
      return;
    }
    hosts.home.hidden = false;
    root.dataset.place = place;
    scene.frame(hosts[place], place);
    draw(0);
    if (!raf && !motion.matches) raf = requestAnimationFrame(tick);
  }

  function show(next: Place) {
    animation?.cancel();
    opening = false;
    place = next;
    room.hidden = next !== "room";
    walker.hidden = next !== "out";
    home.setAttribute("aria-expanded", String(next === "room"));
    home.setAttribute("aria-label", next === "out" ? "Return Dee to the portrait" : "Open Dee’s workshop");
    frame();
    if (next === "room") {
      close.focus({ preventScroll: true });
      if (!motion.matches) {
        const box = home.getBoundingClientRect(),
          panel = room.getBoundingClientRect();
        room.style.transformOrigin = box.left + 24 - panel.left + "px " + (box.top + 24 - panel.top) + "px";
        animation = room.animate(
          [
            { transform: "scale(.14)", opacity: 0 },
            { transform: "none", opacity: 1 },
          ],
          { duration: 360, easing: "cubic-bezier(.2,.8,.2,1)" },
        );
      }
    }
  }

  function reset(focus = true) {
    press = null;
    dragging = false;
    delete root.dataset.dragging;
    delete root.dataset.over;
    show("home");
    if (focus) home.focus({ preventScroll: true });
  }

  function load() {
    return (loading ??= import("./builder-scene")
      .then(async ({ createScene }) => {
        if (signal.aborted) return;
        scene = await createScene(signal);
        if (scene && !signal.aborted) frame();
      })
      .catch(() => {
        if (signal.aborted) return;
        delete root.dataset.place;
        home.setAttribute("disabled", "");
        home.setAttribute("aria-label", "Dee in a yellow hard hat");
      }));
  }

  function overHome(px: number, py: number) {
    const r = home.getBoundingClientRect();
    return px >= r.left - 16 && px <= r.right + 16 && py >= r.top - 16 && py <= r.bottom + 16;
  }

  function drop() {
    dragging = false;
    delete root.dataset.dragging;
    delete root.dataset.over;
    const start = walker.style.transform;
    const duration = Math.min(520, Math.sqrt(-y / 2400) * 1000);
    x = clampX(x);
    y = 0;
    direction = x > innerWidth / 2 ? -1 : 1;
    pause = duration / 1000 + 0.35;
    position();
    animation = walker.animate([{ transform: start }, { transform: walker.style.transform }], {
      duration,
      easing: "cubic-bezier(.55,0,1,.45)",
    });
    home.focus({ preventScroll: true });
  }

  function begin(e: PointerEvent) {
    if (!e.isPrimary || e.button !== 0) return;
    suppressClick = false;
    if (motion.matches || !scene || (place !== "home" && e.currentTarget === home)) return;
    const r = hosts[place].getBoundingClientRect();
    const sourceHeight = place === "home" ? 0.12 : (e.clientY - r.top) / r.height;
    press = {
      id: e.pointerId,
      x: e.clientX,
      y: e.clientY,
      offsetX: place === "home" ? 0 : e.clientX - r.left - r.width / 2,
      offsetY: Math.min(0.88, Math.max(0.1, sourceHeight)),
    };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  for (const target of [home, grab, release, hit]) target.addEventListener("pointerdown", begin, { signal });
  window.addEventListener(
    "pointermove",
    (e) => {
      if (!e.isPrimary) return;
      pointer = { x: e.clientX, y: e.clientY };
      if (press?.id !== e.pointerId) return;
      if (!dragging) {
        if (Math.hypot(e.clientX - press.x, e.clientY - press.y) < 5) return;
        dragging = suppressClick = true;
        root.dataset.dragging = "";
        show("out");
      }
      x = e.clientX - press.offsetX;
      y = Math.min(0, e.clientY - innerHeight + walker.clientHeight * (1 - press.offsetY));
      position();
      root.toggleAttribute("data-over", overHome(e.clientX, e.clientY));
    },
    { signal },
  );
  function finish(e: PointerEvent) {
    if (e.pointerType === "touch") pointer = null;
    if (press?.id !== e.pointerId) return;
    press = null;
    if (!dragging) return;
    if (e.type === "pointercancel" || overHome(e.clientX, e.clientY)) reset();
    else drop();
  }
  window.addEventListener("pointerup", finish, { signal });
  window.addEventListener("pointercancel", finish, { signal });
  document.addEventListener(
    "pointerout",
    (e) => {
      if (!e.relatedTarget) pointer = null;
    },
    { signal },
  );
  document.addEventListener(
    "pointerdown",
    (e) => {
      if ((place === "room" || opening) && !root.contains(e.target as Node)) reset(false);
    },
    { signal },
  );
  document.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Escape" && (place !== "home" || opening)) {
        e.preventDefault();
        reset();
      }
    },
    { signal },
  );
  room.addEventListener(
    "focusout",
    (e) => {
      if (place === "room" && e.relatedTarget && !root.contains(e.relatedTarget as Node)) reset(false);
    },
    { signal },
  );
  home.addEventListener(
    "click",
    async (e) => {
      if (suppressClick && e.detail) return;
      if (place !== "home" || opening) return reset();
      opening = true;
      await load();
      if (!signal.aborted && opening && scene) show("room");
    },
    { signal },
  );
  close.addEventListener("click", () => reset(), { signal });
  hit.addEventListener(
    "click",
    (e) => {
      if (!suppressClick || !e.detail) reset();
    },
    { signal },
  );
  release.addEventListener(
    "click",
    (e) => {
      if (place !== "room" || motion.matches || (suppressClick && e.detail)) return;
      const r = room.getBoundingClientRect();
      x = r.left + r.width / 2;
      show("out");
      y = Math.min(0, r.top + (r.height + walker.clientHeight) / 2 - innerHeight);
      position();
      drop();
    },
    { signal },
  );
  const observer = new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    if (visible && scene && !raf && !motion.matches) raf = requestAnimationFrame(tick);
  });
  observer.observe(home);
  window.addEventListener("resize", frame, { signal });
  motion.addEventListener(
    "change",
    () => {
      reset(false);
      if (!motion.matches) void load();
    },
    { signal },
  );
  // Defer WebGL and the rig until someone interacts with the page.
  document.addEventListener(
    "pointermove",
    () => {
      if (!motion.matches) void load();
    },
    { once: true, signal },
  );
  return () => {
    controller.abort();
    animation?.cancel();
    observer.disconnect();
    cancelAnimationFrame(raf);
  };
}
