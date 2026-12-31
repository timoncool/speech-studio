import { Component, createRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { ImageOff } from "lucide-react";
import Aura from "./Aura";
import Bands from "./Bands";
import Wave from "./Wave";
import type { TalkStyle, VisualProps } from "./visual";

class VisualBoundary extends Component<{ children: ReactNode; fallback: ReactNode; look: TalkStyle }> {
  state = { failed: false };
  private host = createRef<HTMLDivElement>();

  private fail = () => this.setState({ failed: true });

  componentDidMount() {
    const element = this.host.current!;
    element.addEventListener("webglcontextlost", this.fail, true);
    element.addEventListener("contextlost", this.fail, true);
    if (this.props.look === "wave" || this.state.failed) return;
    // The renderers return silently when their canvas has no context.
    try {
      const canvas = element.querySelector("canvas");
      if (!canvas) return;
      const context = this.props.look === "aura"
        ? canvas.getContext("webgl", { premultipliedAlpha: true, alpha: true, antialias: false })
        : canvas.getContext("2d");
      if (!context) this.fail();
    } catch (error) {
      console.error("[ERROR] Live canvas:", error);
      this.fail();
    }
  }

  componentWillUnmount() {
    const element = this.host.current!;
    element.removeEventListener("webglcontextlost", this.fail, true);
    element.removeEventListener("contextlost", this.fail, true);
  }

  static getDerivedStateFromError() {
    return { failed: true };
  }

  render() {
    return <div ref={this.host} className="contents">
      {this.state.failed ? this.props.fallback : this.props.children}
    </div>;
  }
}

type PictureProps = VisualProps & { look: TalkStyle };

function Picture({ look, fallback, ...props }: PictureProps & { fallback: ReactNode }) {
  const [supported] = useState(() => Boolean(document.createElement("canvas").getContext("2d")));
  if (!supported) return fallback;
  if (look === "wave") return <Wave {...props} />;
  if (look === "bars" || look === "radial" || look === "matrix") return <Bands look={look} {...props} />;
  return <Aura {...props} />;
}

export default function TalkVisual({ compact, ...props }: PictureProps & { compact?: boolean }) {
  const { t } = useTranslation();
  const message = t("uxliveflow.unavailable");
  const fallback = compact
    ? <span role="img" aria-label={message} title={message} className="shrink-0 px-2"><ImageOff size={18} /></span>
    : <p className="flex items-center gap-2 text-[13px] text-[var(--color-muted)]"><ImageOff size={18} />{message}</p>;
  return <VisualBoundary key={props.look} look={props.look} fallback={fallback}>
    <Picture {...props} fallback={fallback} />
  </VisualBoundary>;
}
