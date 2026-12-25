let stop: (() => void) | undefined;

export function stopPreview() {
  stop?.();
}

export function playPreview(url: string, done: (error: boolean) => void) {
  stopPreview();
  const audio = new Audio(url);
  const finish = (error: boolean) => {
    if (stop !== cancel) return;
    stop = undefined;
    audio.pause();
    done(error);
  };
  const cancel = () => finish(false);
  stop = cancel;
  audio.onended = audio.onpause = cancel;
  audio.onerror = () => finish(true);
  void audio.play().catch(() => finish(true));
  return cancel;
}
