# TUI bug
1. 在输入栏输入内容并按下回车键后，shadow未回复之前，输入内容会停留在输入栏中，会让用户错认为忘记按回车键了，这一点在之前不是这样的，不知道是哪次引入了这个bug
2. 现在tui中不显示思考内容了，在session日志中有记录相关思考内容，这个是之前开发引入的bug还是与更换模型供应商有关系，我觉得关系不大，因为日志有相关内容，表观看起来更像是某次开发引入的bug


# TUI Improve
1. 状态栏最左侧的`? for short cuts`无用，需要移除
2. 状态栏需要显示当前的permission mode：ask，allow，never
3. 状态栏需要显示当前的reasoning effort：low，medium，high， max等
4. 需要通过shift+tab组合键修改permission mode，注意该操作不会修改配置文件，只是会修改本次shadow运行时的permission mode，下次shadow重启后会重新加载配置文件中的配置
5. 需要可以在输入栏中通过命令`/effort`临时调整reasoning effort，注意该操作不会修改配置文件，只是会修改本次shadow运行时的reasoning effort，下次shadow重启后会重新加载配置文件中的配置
第5项可能丢弃之前的kv-cache
4和5的具体实现，不要自己乱编，需要仔细参考claude code和codex的实现