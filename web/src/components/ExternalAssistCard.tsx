import { assistMessage, type AssistTopic } from '../utils/externalAssist';
import { Clamp } from './Clamp';
import { CopyButton } from './CopyButton';

/** Text to send to someone, shown exactly as it is copied. */
export function MessageToSend({ label, text }: { label: string; text: string }) {
  return (
    <div>
      <div className="flex items-center justify-between gap-3">
        <h3 className="text-xs text-faint">{label}</h3>
        <CopyButton label={label} text={text} caption="复制内容" />
      </div>
      <div className="mt-1.5 rounded-lg border border-line px-4 py-3">
        <Clamp maxHeight={200}>
          <p className="whitespace-pre-wrap text-[13px] leading-relaxed text-muted [overflow-wrap:anywhere]">
            {text}
          </p>
        </Clamp>
      </div>
    </div>
  );
}

/** Who has to help from outside the repository, and what to send them. */
export function AssistTopics({ topics }: { topics: AssistTopic[] }) {
  return (
    <div className="divide-y divide-line">
      {topics.map((topic) => (
        <div key={`${topic.blocker.id}-${topic.option.id}`} className="space-y-3 px-5 py-4">
          <div>
            <h3 className="text-xs text-faint">协助方</h3>
            <p className="mt-0.5 text-sm font-medium text-fg">{topic.assist.party || '未指明'}</p>
            <p className="mt-0.5 text-[13px] text-faint">
              {topic.blocker.status === 'resolved' ? '已选方案' : '选择此方案时需要'}：
              {topic.option.label}
            </p>
          </div>
          <MessageToSend
            label="发给协助方的内容"
            text={assistMessage(topic.blocker.title, topic.assist)}
          />
        </div>
      ))}
    </div>
  );
}

export function ExternalAssistCard({ topics }: { topics: AssistTopic[] }) {
  if (topics.length === 0) return null;
  return (
    <section aria-label="外部协助" className="fb-card">
      <h2 className="border-b border-line px-5 py-3 text-sm font-semibold text-fg">外部协助</h2>
      <AssistTopics topics={topics} />
    </section>
  );
}
