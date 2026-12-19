import {
  AnimationClip,
  AnimationMixer,
  CircleGeometry,
  DirectionalLight,
  Euler,
  HemisphereLight,
  MathUtils,
  Mesh,
  MeshBasicMaterial,
  OrthographicCamera,
  Quaternion,
  Scene,
  WebGLRenderer,
  type Object3D,
  type SkinnedMesh,
  type Texture,
} from "three";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";
import { MeshoptDecoder } from "three/addons/libs/meshopt_decoder.module.js";
import { workshop } from "./workshop";

export type Place = "home" | "room" | "out";
const { clamp, damp } = MathUtils;
const walkRate = 0.65;

function dispose(root: Object3D) {
  const resources = new Set<{ dispose(): void }>();
  root.traverse((node) => {
    const mesh = node as SkinnedMesh;
    if (mesh.geometry) resources.add(mesh.geometry);
    if (mesh.skeleton) resources.add(mesh.skeleton);
    const materials = Array.isArray(mesh.material) ? mesh.material : [mesh.material];
    for (const material of materials) {
      if (!material) continue;
      resources.add(material);
      for (const value of Object.values(material)) {
        if (value && typeof value === "object" && "isTexture" in value) resources.add(value as Texture);
      }
    }
  });
  resources.forEach((resource) => resource.dispose());
}

export async function createScene(signal: AbortSignal) {
  const loader = new GLTFLoader().setMeshoptDecoder(MeshoptDecoder);
  const { scene: model, animations } = await loader.loadAsync("/builder/dee-builder.glb");
  if (signal.aborted) {
    dispose(model);
    return;
  }
  const scene = new Scene();
  const camera = new OrthographicCamera(-1, 1, 1, -1, 0.1, 30);
  const renderer = new WebGLRenderer({ antialias: true, alpha: true, powerPreference: "low-power" });
  renderer.setPixelRatio(Math.min(devicePixelRatio, 2));
  const workshopGroup = workshop();
  const shadow = new Mesh(
    new CircleGeometry(1, 48),
    new MeshBasicMaterial({
      color: 0x161616,
      transparent: true,
      opacity: 0.12,
      depthWrite: false,
    }),
  );
  shadow.scale.set(0.29, 0.21, 1);
  shadow.rotation.x = -Math.PI / 2;
  shadow.position.y = 0.003;
  workshopGroup.add(shadow);
  workshopGroup.rotation.x = 0.165;
  const sun = new DirectionalLight(0xffffff, 2.2);
  sun.position.set(-2, 4, 4);
  const rim = new DirectionalLight(0xc9deff, 1.15);
  rim.position.set(2, 2, -3);
  scene.add(new HemisphereLight(0xffffff, 0x8d8379, 2.2), sun, rim, model, workshopGroup);

  const mixer = new AnimationMixer(model);
  signal.addEventListener(
    "abort",
    () => {
      mixer.stopAllAction();
      mixer.uncacheRoot(model);
      dispose(scene);
      renderer.dispose();
      renderer.forceContextLoss();
      renderer.domElement.remove();
    },
    { once: true },
  );
  const clip = (name: string) => AnimationClip.findByName(animations, name)!;
  const idle = mixer.clipAction(clip("Idle")).play();
  const walk = mixer.clipAction(clip("Walk")).play();
  walk.timeScale = walkRate;
  const hang = clip("Hang");
  const legs = /^(Hips\.quaternion|(Left|Right)(UpLeg|Leg|Foot|ToeBase)\.)/;
  const carry = mixer
    .clipAction(
      new AnimationClip("Carry", hang.duration, [
        ...hang.tracks.filter((track) => legs.test(track.name)),
        ...clip("Idle").tracks.filter((track) => !legs.test(track.name)),
      ]),
    )
    .play();

  let face: SkinnedMesh | undefined;
  model.traverse((node) => {
    const mesh = node as SkinnedMesh;
    if (mesh.isMesh) mesh.frustumCulled = false;
    if (mesh.morphTargetDictionary?.Squint !== undefined) {
      face = mesh;
      mesh.morphTargetInfluences!.fill(0);
    }
  });
  const joints = ["Spine", "neck", "Head"].map((name) => {
    const bone = model.getObjectByName(name)!;
    return { bone, base: bone.quaternion.clone() };
  });
  const parent = new Quaternion();
  const offset = new Quaternion();
  const inverse = new Quaternion();
  const angles = new Euler();
  let yaw = 0,
    pitch = 0,
    body = 0,
    smile = 0,
    blinking = 3;
  let walking = 0,
    carried = 0,
    ppm = 0;
  let place: Place;

  return {
    frame(host: HTMLElement, next: Place) {
      const w = host.clientWidth,
        h = host.clientHeight;
      host.append(renderer.domElement);
      renderer.setSize(w, h);
      const room = next === "room";
      const bust = next === "home";
      const narrow = w / h < 1.55;
      ppm = bust ? w / 0.36 : room ? h * (narrow ? 0.385 : 0.406) : (h - 12) / 1.75;
      const tilt = bust ? 0 : room ? 0.12 : 0.1;
      camera.position.set(0, 8 * Math.sin(tilt), 8 * Math.cos(tilt));
      camera.lookAt(0, 0, 0);
      camera.right = w / (2 * ppm);
      camera.left = -camera.right;
      camera.top = bust ? 1.755 : (room ? h * (narrow ? 0.815 : 0.834) : h - 6) / ppm;
      camera.bottom = camera.top - h / ppm;
      camera.updateProjectionMatrix();
      workshopGroup.visible = room;
      if (place !== next) {
        body = room ? -0.33 : 0;
        carried = walking = yaw = pitch = 0;
        place = next;
      }
    },
    draw(dt: number, dx: number, dy: number, tracking: boolean, held: boolean, direction: number) {
      walking = damp(walking, direction ? 1 : 0, 6, dt);
      carried = damp(carried, held ? 1 : 0, 8, dt);
      walk.setEffectiveWeight((1 - carried) * walking);
      idle.setEffectiveWeight((1 - carried) * (1 - walking));
      carry.setEffectiveWeight(carried);
      // Undo last frame's look before the mixer updates its changed tracks.
      for (const { bone, base } of joints) bone.quaternion.copy(base);
      mixer.update(dt);
      for (const joint of joints) joint.base.copy(joint.bone.quaternion);
      body = damp(body, direction ? 1.2 * direction : place === "room" ? -0.33 : 0, 5, dt);
      model.rotation.y = body;
      const depth = place === "out" ? 310 : 520;
      const limit = place === "home" ? 0.48 : 0.62;
      yaw = damp(yaw, tracking ? clamp(Math.atan2(dx, depth) - body, -limit, limit) : 0, 9, dt);
      pitch = damp(pitch, tracking ? clamp(Math.atan2(dy, depth), -0.28, 0.34) : 0, 8, dt);
      workshopGroup.rotation.y = 0.35 - yaw * 0.15;
      // Convert the gaze from body space to each joint's parent space.
      const follow = 0.22 * (1 - walking) * (1 - carried);
      joints.forEach(({ bone }, i) => {
        bone.parent!.getWorldQuaternion(parent);
        parent.invert().multiply(model.quaternion);
        inverse.copy(parent).invert();
        const y = yaw * (i === 0 ? follow : (1 - follow) * (i === 1 ? 0.35 : 0.65));
        const x = pitch * (i === 0 ? 0 : i === 1 ? 0.3 : 0.7);
        offset.setFromEuler(angles.set(x, y, 0, "YXZ"));
        bone.quaternion.premultiply(parent.multiply(offset).multiply(inverse));
      });
      if (face) {
        blinking -= dt;
        if (blinking < 0) blinking = 2 + Math.random() * 4;
        smile = damp(smile, tracking && Math.hypot(dx, dy) < 48 ? 0.6 : 0, 4, dt);
        const morphs = face.morphTargetDictionary!;
        face.morphTargetInfluences![morphs.Squint] = blinking < 0.12 ? Math.sin((Math.PI * blinking) / 0.12) : 0;
        face.morphTargetInfluences![morphs.Smile] = smile;
      }
      renderer.render(scene, camera);
      // Planted-foot speed measured from the GLB's Walk clip, in metres per second.
      return Math.sin(body) * walking * walkRate * 0.994 * ppm * dt;
    },
  };
}
