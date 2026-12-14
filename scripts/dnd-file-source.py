"""Gtk4 native URI-list source for the isolated DND smoke test."""
import gi,sys
from pathlib import Path
gi.require_version('Gtk','4.0')
from gi.repository import Gtk,Gdk,GLib
app=Gtk.Application(application_id='org.drin.DndFixture')
def activate(app):
 w=Gtk.ApplicationWindow(application=app,title='File drop fixture',default_width=300,default_height=200)
 label=Gtk.Label(label='Drag local files')
 drag=Gtk.DragSource(actions=Gdk.DragAction.COPY)
 drag.connect('prepare',lambda *args:Gdk.ContentProvider.new_for_bytes('text/uri-list',GLib.Bytes.new(Path(sys.argv[1]).read_bytes())))
 label.add_controller(drag);w.set_child(label);w.present()
app.connect('activate',activate)
app.run([])
