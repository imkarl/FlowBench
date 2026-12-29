import { createContext, useContext } from 'react';

export const NewTaskContext = createContext<{ openNewTask: () => void }>({
  openNewTask: () => {},
});

export function useNewTask() {
  return useContext(NewTaskContext);
}
