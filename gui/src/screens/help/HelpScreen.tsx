// The Help screen: topics (the user documentation), the version and a link
// to the releases page (there is no auto-update).
import { useEffect, useState } from "react";
import type { ScreenProps } from "../../app/screens";
import { commands } from "../../ipc/bindings";
import type { AppInfo } from "../../ipc/bindings";
import { Markdown } from "../../ui/Markdown";
import { TOPICS } from "./topics";

export function HelpScreen(_props: ScreenProps) {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [current, setCurrent] = useState(0);

  useEffect(() => {
    commands.appInfo().then(setInfo, () => {});
  }, []);

  const topic = TOPICS[current];
  return (
    <section>
      <h2>Help</h2>
      <div className="card row">
        <p className="grow">{info ? `SftpUploader version ${info.version}` : "SftpUploader"}</p>
        <button disabled={!info} title={info?.releasesUrl} onClick={() => commands.openReleasesPage().catch(() => {})}>
          Releases page
        </button>
      </div>
      <div className="two help">
        <ul aria-label="Topics" className="topics">
          {TOPICS.map((t, i) => (
            <li key={t.title}>
              <button className={`link${i === current ? " on" : ""}`} aria-current={i === current ? "true" : undefined} onClick={() => setCurrent(i)}>
                {t.title}
              </button>
            </li>
          ))}
        </ul>
        <article className="doc card">
          <Markdown source={topic.markdown} />
        </article>
      </div>
    </section>
  );
}
