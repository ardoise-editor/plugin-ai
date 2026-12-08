# The chat panel, before and after

Each picture shows four moments: a turn of OpenCode, a new conversation, an
account that is not logged in, a permission.

| | Before | After |
| --- | --- | --- |
| 380 px, dark | ![](before-380-dark.png) | ![](after-380-dark.png) |
| 380 px, light | ![](before-380-light.png) | ![](after-380-light.png) |
| Wide, dark | ![](before-wide-dark.png) | ![](after-wide-dark.png) |
| Wide, light | ![](before-wide-light.png) | ![](after-wide-light.png) |

## What the SDK (0.22) does not allow yet

| In the mockups | What is missing | What is done instead |
| --- | --- | --- |
| *Open a terminal* for `claude /login` | No call opens a terminal, or a panel of another plugin | *Copy the command*, with the folder of the account |
| A red card for an error, one in the accent for a permission | A card has one look | The title is red, or has a warning picto |
| The dot of the mode inside its list | The options of a select are plain text, and emoji are not drawn in color everywhere | A picture beside the list |
| A row that wraps | A row does not, and the plugin is not told its width | The plugin cuts the rows itself, from the size a screen one pixel high sends back and an estimate of the width of the texts |
| The folder in the mono font, the title in bold | A button has one font | The usual font |
| A field with the background of the panel | The background of an editor is not chosen | The usual one |
| A field that grows with its text | The height of an editor is fixed | The plugin counts the lines and draws it again |
| The picto *send* | Not one of those the editor knows | *play*, as before |
| The gauge in the accent | A picture does not know the colors of the theme | Green, amber from 70 %, red from 90 % |

## What differs on purpose

- *Always for this folder* keeps the words of the rule (`Bash(npm run lint:*)`,
  and where it is written): they say how far it goes, which is not always the
  folder.
- The dot of a mode of another agent is grey when its name does not tell what
  it lets through (`build` of OpenCode).
- The field to say why something is refused stays in the card.
