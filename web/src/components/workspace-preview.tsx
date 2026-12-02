import { useSyncExternalStore } from 'react';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import codexIcon from '../../assets/providers/codex.svg';
import claudeIcon from '../../assets/providers/claude.svg';

const sidebarMedia = '(min-width: 641px)';
const hasSidebar = () => window.matchMedia(sidebarMedia).matches;

function subscribeToSidebar(notify: () => void) {
  const query = window.matchMedia(sidebarMedia);
  query.addEventListener('change', notify);
  return () => query.removeEventListener('change', notify);
}

export function WorkspacePreview() {
  const sidebar = useSyncExternalStore(subscribeToSidebar, hasSidebar, () => true);

  return (
    <div className="app-frame" id="workspace" role="group" aria-labelledby="preview-title">
      <div className="app-bar">
        <span className="window-dots" aria-hidden="true"><i /><i /><i /></span>
        <h2 id="preview-title">Meridian</h2>
        <span className="app-tag">Example workspace</span>
      </div>
      <Tabs className="app-layout" defaultValue="request" orientation={sidebar ? 'vertical' : 'horizontal'}>
        <div className="thread-rail">
          <div className="project">
            <svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" /></svg>
            fieldnotes-api
          </div>
          <TabsList className="thread-tabs" aria-label="Example threads">
            <TabsTrigger value="request">
              <img src={codexIcon} width={18} height={18} alt="" />
              <span>Add request IDs</span>
            </TabsTrigger>
            <TabsTrigger value="cache">
              <img src={claudeIcon} width={18} height={18} alt="" />
              <span>Choose a cache</span>
            </TabsTrigger>
          </TabsList>
          <span className="local-label"><i aria-hidden="true" /> Local workspace</span>
        </div>

        <TabsContent className="thread-view" value="request" forceMount>
          <div className="thread-heading">
            <div>
              <h3>Add request IDs</h3>
              <span>Codex</span>
            </div>
            <span className="thread-status">
              <svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true"><path d="m2 6 2.5 2.5L10 3" /></svg>
              Complete
            </span>
          </div>
          <div className="thread-body">
            <p className="prompt">Add a request ID to each HTTP response and log it with the request.</p>
            <p className="agent-reply">The middleware now forwards an existing request ID or creates one if it’s missing.</p>
            <details className="demo-diff">
              <summary>
                <span aria-hidden="true" className="chevron" />
                File changes
                <span className="diff-count">1 file</span>
              </summary>
              <div className="diff-file"><code>src/middleware.rs</code></div>
              <pre><code>+ response.set_request_id(request_id);</code></pre>
            </details>
          </div>
          <div className="app-footer"><span>Git checkpoint captured</span><code>main</code></div>
        </TabsContent>

        <TabsContent className="thread-view" value="cache" forceMount>
          <div className="thread-heading">
            <div>
              <h3>Choose a cache</h3>
              <span>Claude Code via ACP</span>
            </div>
            <span className="thread-status waiting"><i aria-hidden="true" /> Waiting</span>
          </div>
          <div className="thread-body">
            <p className="prompt">Cache search results, but check with me before adding a service.</p>
            <div className="demo-question">
              <span className="question-label">Agent question</span>
              <p>Where should the search cache live?</p>
              <ul>
                <li>In memory</li>
                <li>In Redis</li>
              </ul>
            </div>
          </div>
          <div className="app-footer"><span>Waiting for your answer</span><code>main</code></div>
        </TabsContent>
      </Tabs>
    </div>
  );
}
