import { useId } from "@crab-dev/aot-dom";

export function WakeMark() {
  const id = useId().replace(/:/g, "");
  return <svg className="wake-mark" viewBox="0 0 116 84" fill="none" aria-hidden="true">
    <defs>
      <linearGradient id={id + "down"} x1="0" y1="0" x2=".3" y2="1">
        <stop stopColor="#44ceff" />
        <stop offset="1" stopColor="#1665f8" />
      </linearGradient>
      <linearGradient id={id + "up"} x1="0" y1="1" x2=".85" y2="0">
        <stop stopColor="#3239dc" />
        <stop offset=".55" stopColor="#3268ff" />
        <stop offset="1" stopColor="#3a9bff" />
      </linearGradient>
    </defs>
    <path fill={"url(#" + id + "down)"} d="M2 10Q0 4 7 4H22Q27 4 29 10L46 62 38 80H31Q25 80 23 73Z"/>
    <path fill={"url(#" + id + "up)"} d="M22 70Q26 79 31 64L48 11Q50 4 56 4H63L71 20 53 73Q51 80 44 80H31Q25 80 22 70Z"/>
    <path fill={"url(#" + id + "down)"} d="M46 17Q51 3 56 19L73 73Q75 80 82 80H88L94 62 73 11Q71 4 64 4H56Q49 4 46 17Z"/>
    <path fill={"url(#" + id + "up)"} d="M70 64Q75 78 80 62L96 10Q98 4 103 4H111Q117 4 115 10L94 73Q92 80 85 80H80Q73 80 70 64Z"/>
  </svg>;
}

export function ArrowRight() {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" width="19" height="19" aria-hidden="true">
    <path d="M4 12h16m-7-7 7 7-7 7" />
  </svg>;
}
