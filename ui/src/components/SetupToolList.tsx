import type { SetupTool } from "../bindings";
import ContextMenu from "./ContextMenu";
import { Button, Group, GroupRow, Notice, useContextMenu } from "./ui";

interface Props {
  tools: SetupTool[];
  toolErrors: Record<string, string>;
  onOpenTool: (id: string) => void;
}

/** The "name, what it is, Open" rows of Setup's link steps and of the install-USB panel. Each row's menu offers its Open button. */
export function SetupToolList({ tools, toolErrors, onOpenTool }: Props) {
  const menu = useContextMenu<string>();
  const { target, close } = menu;
  const menuTool = target ? tools.find((t) => t.id === target.value) : undefined;
  return (
    <>
      <Group className="setup-tools">
        {tools.map((t) => {
          const bound = menu.bind(t.id);
          return (
            <GroupRow
              key={t.id}
              className={`setup-tool${target?.value === t.id ? " menu" : ""}`}
              data-tool={t.id}
              role="group"
              aria-label={t.name}
              tabIndex={0}
              onContextMenu={bound.onContextMenu}
              onKeyDown={bound.onKeyDown}
              label={
                <>
                  <strong>{t.name}</strong> <span className="muted-inline">{t.purpose}</span>
                  {toolErrors[t.id] && (
                    <Notice tone="error" role="alert">
                      {toolErrors[t.id]}
                    </Notice>
                  )}
                </>
              }
            >
              <Button size="small" title={t.url} onClick={() => onOpenTool(t.id)}>
                Open
              </Button>
            </GroupRow>
          );
        })}
      </Group>
      {target && menuTool && (
        <ContextMenu
          key={`${target.value}:${target.x}:${target.y}`}
          x={target.x}
          y={target.y}
          items={[{ kind: "action", label: "Open", onSelect: () => onOpenTool(menuTool.id) }]}
          onClose={close}
          label={`${menuTool.name} actions`}
        />
      )}
    </>
  );
}
