// Skarn — Live Collapsible Task List Widget (Card W2).
// Pinned directly above AgentComposer inside AgentConversationSurface.
// Reads authoritative todos from PlanStore/todos.json and dispatches explicit
// ToggleSessionTask / MutateSessionTasks commands.
import React, { useState } from 'react';
import {
  BlockedShieldGlyph,
  ChevronDown,
  ChevronUp,
  Plus,
  TaskChecklistGlyph,
  VerifiedCheckGlyph,
} from '../../../components/icons';
import type { AgentTodo, TodoStatus } from '../types';
import { agentStore } from '../agent-store';
import './agent-task-list.css';

export type AgentTaskListProps = {
  todos: AgentTodo[];
  defaultExpanded?: boolean;
  onToggleTask?: (taskId: string, nextStatus: TodoStatus) => void | Promise<unknown>;
  onAddTask?: (title: string) => void | Promise<unknown>;
  onClearCompleted?: () => void | Promise<unknown>;
};

const RING_RADIUS = 5;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

export const AgentTaskList: React.FC<AgentTaskListProps> = ({
  todos,
  defaultExpanded = false,
  onToggleTask,
  onAddTask,
  onClearCompleted,
}) => {
  const [expanded, setExpanded] = useState(defaultExpanded);
  const [newTitle, setNewTitle] = useState('');

  const completedCount = todos.filter((todo) => todo.status === 'completed').length;
  const inProgressTodo = todos.find((todo) => todo.status === 'in_progress');
  const blockedTodo = todos.find((todo) => todo.status === 'blocked');
  const nextPendingTodo = todos.find((todo) => todo.status === 'pending');

  const summaryLabel = (() => {
    if (todos.length === 0) return 'No tasks yet';
    if (inProgressTodo) return inProgressTodo.activeForm || inProgressTodo.text;
    if (blockedTodo) return blockedTodo.text;
    if (nextPendingTodo) return nextPendingTodo.text;
    return 'All tasks complete';
  })();

  const progressRatio = todos.length > 0 ? completedCount / todos.length : 0;
  const dashOffset = RING_CIRCUMFERENCE * (1 - progressRatio);
  const hasInProgress = Boolean(inProgressTodo);
  const allComplete = todos.length > 0 && completedCount === todos.length;

  const handleToggle = (todo: AgentTodo) => {
    const nextStatus: TodoStatus = todo.status === 'completed' ? 'pending' : 'completed';
    if (onToggleTask) {
      void onToggleTask(todo.id, nextStatus);
      return;
    }
    void agentStore.toggleSessionTask(todo.id, nextStatus);
  };

  const handleAdd = (event: React.FormEvent) => {
    event.preventDefault();
    const trimmed = newTitle.trim();
    if (!trimmed) return;
    setNewTitle('');
    if (onAddTask) {
      void onAddTask(trimmed);
      return;
    }
    void agentStore.addSessionTask(trimmed);
  };

  const handleClearCompleted = (event?: React.MouseEvent) => {
    event?.stopPropagation();
    if (onClearCompleted) {
      void onClearCompleted();
      return;
    }
    void agentStore.clearCompletedSessionTasks();
  };

  return (
    <section
      className={`agent-task-list${expanded ? ' is-expanded' : ''}`}
      aria-label="Session task list"
    >
      <div className="agent-task-bar">
        <button
          type="button"
          className="agent-task-bar-trigger"
          onClick={() => setExpanded((cur) => !cur)}
          aria-expanded={expanded}
          aria-controls="agent-task-list-body"
          title={expanded ? 'Collapse task list' : 'Expand task list'}
        >
          <TaskChecklistGlyph size={13} className="agent-task-bar-glyph" aria-hidden="true" />
          <svg
            width="14"
            height="14"
            viewBox="0 0 14 14"
            className={`agent-task-progress-ring${hasInProgress ? ' is-live' : ''}${
              allComplete ? ' is-complete' : ''
            }`}
            aria-hidden="true"
          >
            <circle
              cx="7"
              cy="7"
              r={RING_RADIUS}
              className="agent-task-ring-track"
            />
            <circle
              cx="7"
              cy="7"
              r={RING_RADIUS}
              className="agent-task-ring-arc"
              strokeDasharray={RING_CIRCUMFERENCE}
              strokeDashoffset={dashOffset}
              transform="rotate(-90 7 7)"
            />
          </svg>
          <span className="agent-task-bar-summary">{summaryLabel}</span>
          <span
            className="agent-task-bar-count tabular-nums"
            aria-label={`${completedCount} of ${todos.length} tasks completed`}
          >
            {completedCount} / {todos.length}
          </span>
          {expanded ? (
            <ChevronDown size={12} className="agent-task-bar-chevron" aria-hidden="true" />
          ) : (
            <ChevronUp size={12} className="agent-task-bar-chevron" aria-hidden="true" />
          )}
        </button>

        {completedCount > 0 && !expanded && (
          <button
            type="button"
            className="agent-task-clear-inline"
            onClick={handleClearCompleted}
            title="Clear completed tasks"
          >
            Clear done
          </button>
        )}
      </div>

      {expanded && (
        <div id="agent-task-list-body" className="agent-task-body">
          {todos.length === 0 ? (
            <p className="agent-task-empty">No tasks in this session yet.</p>
          ) : (
            <ul className="agent-task-rows" role="list">
              {todos.map((todo) => {
                const isDone = todo.status === 'completed';
                const nextLabel = isDone
                  ? `Mark "${todo.text}" pending`
                  : `Mark "${todo.text}" completed`;
                return (
                  <li
                    key={todo.id}
                    className={`agent-task-row is-${todo.status}`}
                    data-status={todo.status}
                  >
                    <button
                      type="button"
                      className="agent-task-toggle"
                      aria-label={nextLabel}
                      aria-pressed={isDone}
                      onClick={() => handleToggle(todo)}
                    >
                      {todo.status === 'completed' ? (
                        <VerifiedCheckGlyph size={12} className="agent-task-icon-completed" />
                      ) : todo.status === 'blocked' ? (
                        <BlockedShieldGlyph size={12} className="agent-task-icon-blocked" />
                      ) : todo.status === 'in_progress' ? (
                        <svg
                          width="14"
                          height="14"
                          viewBox="0 0 14 14"
                          className="agent-task-icon-active"
                          aria-hidden="true"
                        >
                          <circle cx="7" cy="7" r="4.5" className="agent-task-ring-track" />
                          <path
                            d="M 7 2.5 A 4.5 4.5 0 0 1 11.5 7"
                            className="agent-task-active-arc"
                          />
                        </svg>
                      ) : (
                        <svg
                          width="14"
                          height="14"
                          viewBox="0 0 14 14"
                          className="agent-task-icon-pending"
                          aria-hidden="true"
                        >
                          <circle cx="7" cy="7" r="4.5" />
                        </svg>
                      )}
                    </button>
                    <div className="agent-task-row-text">
                      <span className="agent-task-title">{todo.text}</span>
                      {todo.status === 'in_progress' &&
                        todo.activeForm &&
                        todo.activeForm !== todo.text && (
                          <span className="agent-task-active-form">{todo.activeForm}</span>
                        )}
                    </div>
                    {todo.status === 'blocked' && (
                      <span className="agent-task-blocked-badge">Blocked</span>
                    )}
                  </li>
                );
              })}
            </ul>
          )}

          <div className="agent-task-footer">
            <form className="agent-task-add-form" onSubmit={handleAdd}>
              <input
                type="text"
                className="agent-task-add-input"
                value={newTitle}
                onChange={(event) => setNewTitle(event.target.value)}
                placeholder="+ Add task…"
                aria-label="New task title"
              />
              <button
                type="submit"
                className="agent-task-add-btn"
                disabled={!newTitle.trim()}
                aria-label="Add task"
              >
                <Plus size={11} aria-hidden="true" />
                <span>Add</span>
              </button>
            </form>
            {completedCount > 0 && (
              <button
                type="button"
                className="agent-task-clear-btn"
                onClick={handleClearCompleted}
              >
                Clear done
              </button>
            )}
          </div>
        </div>
      )}
    </section>
  );
};
